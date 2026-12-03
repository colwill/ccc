use crate::place::{self, Found};
use crate::{catalog, Info, SERVE_FLAG};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

// why a call came to nothing - an HTTP status, and what to tell the person
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Fault {
    pub status: u16,
    pub message: String,
}

impl Fault {
    pub fn new(status: u16, message: impl Into<String>) -> Fault {
        Fault { status, message: message.into() }
    }

    // a plugin that is not added here, and how to add it
    pub fn missing(name: &str) -> Fault {
        let what = catalog::named(name).map(|p| format!(" ({})", p.what)).unwrap_or_default();
        Fault::new(404, format!("this needs the {name} plugin, which is not added here - `ccc add {name}` adds it{what}"))
    }
}

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Fault {}

type Answer = Result<Value, Fault>;
type Waiting = Arc<Mutex<HashMap<u64, mpsc::Sender<Answer>>>>;

// one plugin, running, and the calls waiting on it
pub struct Link {
    pub info: Info,
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    waiting: Waiting,
    next: AtomicU64,
    alive: Arc<AtomicBool>,
}

impl Link {
    // `found` started serving, with `env` set
    pub fn start(found: &Found, env: &[(String, String)]) -> std::io::Result<Link> {
        let mut cmd = Command::new(&found.path);
        cmd.arg(SERVE_FLAG).envs(env.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        Link::spawn(cmd, found.info.clone())
    }

    // any program that speaks the protocol on its stdin and stdout
    pub fn spawn(mut cmd: Command, info: Info) -> std::io::Result<Link> {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn()?;
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
        let waiting: Waiting = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (w, a, name) = (waiting.clone(), alive.clone(), info.name.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
                let Some(id) = v.get("id").and_then(Value::as_u64) else { continue };
                let answer = match v.get("error") {
                    Some(e) => Err(serde_json::from_value(e.clone()).unwrap_or_else(|_| Fault::new(500, e.to_string()))),
                    None => Ok(v.get("result").cloned().unwrap_or(Value::Null)),
                };
                if let Some(tx) = w.lock().unwrap_or_else(|p| p.into_inner()).remove(&id) {
                    let _ = tx.send(answer);
                }
            }
            // gone: said first, so a call made from here on sees it, then every call waiting is told
            a.store(false, Ordering::SeqCst);
            for (_, tx) in w.lock().unwrap_or_else(|p| p.into_inner()).drain() {
                let _ = tx.send(Err(Fault::new(502, format!("the {name} plugin stopped"))));
            }
        });
        Ok(Link { info, child: Mutex::new(child), stdin: Mutex::new(stdin), waiting, next: AtomicU64::new(1), alive })
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    // `method` called with `params`, waiting at most `timeout` for the answer
    pub fn call(&self, method: &str, params: Value, timeout: Duration) -> Answer {
        let name = &self.info.name;
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = mpsc::channel();
        self.waiting.lock().unwrap_or_else(|p| p.into_inner()).insert(id, tx);
        // after the waiting call is in place - the reader says it is gone before it tells those waiting
        if !self.alive() {
            self.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            return Err(Fault::new(502, format!("the {name} plugin stopped")));
        }
        if self.write(&json!({"id": id, "method": method, "params": params})).is_err() {
            self.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
            return Err(Fault::new(502, format!("the {name} plugin stopped")));
        }
        match rx.recv_timeout(timeout) {
            Ok(answer) => answer,
            Err(_) => {
                self.waiting.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
                Err(Fault::new(504, format!("the {name} plugin did not answer `{method}` within {}s", timeout.as_secs())))
            }
        }
    }

    // `method` told, with nothing to wait for
    pub fn notify(&self, method: &str, params: Value) {
        let _ = self.write(&json!({"method": method, "params": params}));
    }

    fn write(&self, v: &Value) -> std::io::Result<()> {
        let mut stdin = self.stdin.lock().unwrap_or_else(|p| p.into_inner());
        writeln!(stdin, "{v}")?;
        stdin.flush()
    }
}

impl Drop for Link {
    // its stdin closes as the link goes, which ends a plugin that serves; one that does not is stopped
    fn drop(&mut self) {
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        if matches!(child.try_wait(), Ok(None)) {
            std::thread::sleep(Duration::from_millis(50));
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
        }
        let _ = child.wait();
    }
}

// the first call a host makes of each plugin it starts: what it serves, so the plugin can set up
pub const HELLO: &str = "hello";

// a plugin as a host reaches it - running as a program of its own, or held in the host's process
#[derive(Clone)]
enum Conn {
    Linked(Arc<Link>),
    Held(crate::Handler),
}

// The plugins a host keeps running - each started at its first call, greeted with `hello`, and
// started again after it stops. A plugin held in process (`hold`) answers before any program
// would; `held_only` hosts find no program at all, so a test sees only what it holds.
pub struct Hosted {
    links: Mutex<HashMap<String, Arc<Link>>>,
    held: Mutex<HashMap<String, crate::Handler>>,
    // each plugin's answer to `hello`, from its latest start
    greeted: Mutex<HashMap<String, Value>>,
    hello: Value,
    env: Vec<(String, String)>,
    timeout: Duration,
    find: bool,
}

impl Hosted {
    // `version` is the host's ccc, handed to every plugin it starts; `hello` is what each is greeted with
    pub fn new(version: &str, timeout: Duration, hello: Value) -> Hosted {
        Hosted {
            links: Mutex::default(),
            held: Mutex::default(),
            greeted: Mutex::default(),
            hello,
            env: place::env(version),
            timeout,
            find: true,
        }
    }

    // a host that runs no program - only the plugins it is handed to hold
    pub fn held_only(hello: Value) -> Hosted {
        Hosted { find: false, ..Hosted::new("", Duration::from_secs(60), hello) }
    }

    // `name` answered in this process by `handler`, greeted now
    pub fn hold(&self, name: &str, handler: crate::Handler) -> Result<Value, Fault> {
        let answer = handler(HELLO, self.hello.clone())?;
        self.held.lock().unwrap_or_else(|p| p.into_inner()).insert(name.to_string(), handler);
        self.greeted.lock().unwrap_or_else(|p| p.into_inner()).insert(name.to_string(), answer.clone());
        Ok(answer)
    }

    // a plugin to call, started and greeted if it is not running - a fault when it is not added here
    fn conn(&self, name: &str) -> Result<Conn, Fault> {
        if let Some(h) = self.held.lock().unwrap_or_else(|p| p.into_inner()).get(name) {
            return Ok(Conn::Held(h.clone()));
        }
        if !self.find {
            return Err(Fault::missing(name));
        }
        let mut links = self.links.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(l) = links.get(name).filter(|l| l.alive()) {
            return Ok(Conn::Linked(l.clone()));
        }
        let found = place::locate(name).ok_or_else(|| Fault::missing(name))?;
        let link = Arc::new(Link::start(&found, &self.env).map_err(|e| Fault::new(502, format!("starting the {name} plugin ({}): {e}", found.path.display())))?);
        let answer = link.call(HELLO, self.hello.clone(), self.timeout)?;
        self.greeted.lock().unwrap_or_else(|p| p.into_inner()).insert(name.to_string(), answer);
        links.insert(name.to_string(), link.clone());
        Ok(Conn::Linked(link))
    }

    // is `name` here to call - held, running, or added and able to start (it is started to find out)
    pub fn has(&self, name: &str) -> bool {
        self.conn(name).is_ok()
    }

    // what `name` answered `hello` with, starting it if need be
    pub fn greeting(&self, name: &str) -> Result<Value, Fault> {
        self.conn(name)?;
        Ok(self.greeted.lock().unwrap_or_else(|p| p.into_inner()).get(name).cloned().unwrap_or(Value::Null))
    }

    pub fn call(&self, name: &str, method: &str, params: Value) -> Result<Value, Fault> {
        match self.conn(name)? {
            Conn::Held(h) => h(method, params),
            Conn::Linked(l) => l.call(method, params, self.timeout),
        }
    }

    // `method` told to `name` if it is held or running - it is not started for it, so a plugin
    // not added here costs the caller nothing
    pub fn notify(&self, name: &str, method: &str, params: Value) {
        let held = self.held.lock().unwrap_or_else(|p| p.into_inner()).get(name).cloned();
        if let Some(h) = held {
            let _ = h(method, params);
            return;
        }
        let link = self.links.lock().unwrap_or_else(|p| p.into_inner()).get(name).filter(|l| l.alive()).cloned();
        if let Some(l) = link {
            l.notify(method, params);
        }
    }

    // `method` told to every plugin held or running - none is started for it
    pub fn notify_all(&self, method: &str, params: Value) {
        let held: Vec<crate::Handler> = self.held.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        for h in held {
            let _ = h(method, params.clone());
        }
        let links: Vec<Arc<Link>> = self.links.lock().unwrap_or_else(|p| p.into_inner()).values().cloned().collect();
        for l in links.iter().filter(|l| l.alive()) {
            l.notify(method, params.clone());
        }
    }
}
