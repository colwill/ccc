use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;

// the request, as the host read it
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub query: BTreeMap<String, String>,
    // the body, base64 - a page posts bytes as often as text
    #[serde(default)]
    pub body: String,
}

impl Request {
    pub fn get(&self, key: &str) -> Option<&str> {
        self.query.get(key).map(String::as_str)
    }

    pub fn body_bytes(&self) -> Vec<u8> {
        base64::engine::general_purpose::STANDARD.decode(&self.body).unwrap_or_default()
    }

    pub fn new(method: &str, path: &str, query: BTreeMap<String, String>, body: &[u8]) -> Request {
        Request { method: method.into(), path: path.into(), query, body: base64::engine::general_purpose::STANDARD.encode(body) }
    }
}

// what the response carries
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Body {
    Json { value: Value },
    Html { text: String },
    // a small file's bytes, base64, with their media type
    Bytes { base64: String, media: String },
    // a file on this machine the host streams - a voice model runs to hundreds of megabytes
    File { path: PathBuf, media: String },
    Empty,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    pub status: u16,
    pub body: Body,
}

impl Page {
    pub fn json(value: Value) -> Page {
        Page { status: 200, body: Body::Json { value } }
    }

    // an error a page reads as `{"error": ...}`
    pub fn error(status: u16, message: impl Into<String>) -> Page {
        Page { status, body: Body::Json { value: serde_json::json!({ "error": message.into() }) } }
    }

    pub fn html(text: String) -> Page {
        Page { status: 200, body: Body::Html { text } }
    }

    pub fn bytes(bytes: &[u8], media: &str) -> Page {
        Page { status: 200, body: Body::Bytes { base64: base64::engine::general_purpose::STANDARD.encode(bytes), media: media.into() } }
    }

    pub fn file(path: PathBuf, media: &str) -> Page {
        Page { status: 200, body: Body::File { path, media: media.into() } }
    }

    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

// bytes a `Body::Bytes` carries
pub fn decode(base64: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(base64).unwrap_or_default()
}
