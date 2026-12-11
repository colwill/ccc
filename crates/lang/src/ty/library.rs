// What a language's standard library hands back, where there is no source to read: the item an array, map or
// iterator holds, the value an option, result or promise carries, and what the common methods on them return.
// Every answer is one the library's own signature gives - `Vec<T>::first` is an `Option<&T>` - and a method it does
// not list here is left for the caller to settle, never guessed at.
//
// Types the model makes up have names no source could write (`~iter`), so none can be taken for a project's own.
use super::Ty;

// What a library method returns
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lib {
    // this type
    Returns(Ty),
    // something of the library's own: no method the project defines is called on it
    Opaque,
    // what a closure or an unnamed type argument decides - nothing the call itself says
    Unknown,
}

// an iterator over what it carries: whatever the library calls it, the model reads it one way
pub const ITER: &str = "~iter";
// the slot `HashMap::entry` hands back
pub const ENTRY: &str = "~entry";
// what a lock or a `RefCell` lends out, standing for what it guards
pub const GUARD: &str = "~guard";
// a value of the library's whose methods are its own - a string, a number, a type nothing here describes
pub const OPAQUE: &str = "~lib";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    // holds items of its one type argument
    Seq,
    // holds values of its second type argument under keys of its first
    Map,
    // may hold one value: rust `Option`, c++ `optional`
    Opt,
    // a value or an error: rust `Result`
    Res,
    // a value to come: `Promise`, `Task`, a rust future
    Fut,
    // stands for the value it points at, whose methods a call reaches through it
    Ptr,
    // hands out what it guards through methods of its own: a `Mutex`, a `RefCell`
    Cell,
    // a map's slot
    Entry,
    // two named halves: c++ `pair`, c# `KeyValuePair`
    Pair,
}

fn kind(fam: &str, name: &str) -> Option<Kind> {
    use Kind::*;
    if name == ITER || name == "[]" {
        return Some(Seq);
    }
    if name == ENTRY {
        return Some(Entry);
    }
    if name == GUARD {
        return Some(Ptr);
    }
    let k = match fam {
        "rust" => match name {
            // an iterator by the item it names - `impl Iterator<Item = Fees>`. A named adapter (`Peekable<I>`,
            // `hash_map::Iter<K, V>`) carries something else as its argument, and is not read as one.
            "Vec" | "VecDeque" | "LinkedList" | "BinaryHeap" | "BTreeSet" | "HashSet" | "IndexSet" | "SmallVec"
            | "Iterator" | "IntoIterator" | "DoubleEndedIterator" | "ExactSizeIterator" => Seq,
            "HashMap" | "BTreeMap" | "IndexMap" | "FxHashMap" | "AHashMap" | "DashMap" => Map,
            "Option" => Opt,
            "Result" => Res,
            "Future" | "JoinHandle" | "BoxFuture" => Fut,
            "Box" | "Rc" | "Arc" | "Cow" | "Ref" | "RefMut" | "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard"
            | "MappedMutexGuard" | "Pin" | "ManuallyDrop" | "LazyLock" | "LazyCell" | "Lazy" | "AssertUnwindSafe" => Ptr,
            "Mutex" | "RwLock" | "RefCell" | "Cell" | "OnceCell" | "OnceLock" | "Weak" => Cell,
            "Entry" => Entry,
            _ => return None,
        },
        "c" => match name {
            "vector" | "deque" | "list" | "forward_list" | "array" | "span" | "set" | "multiset" | "unordered_set"
            | "unordered_multiset" | "initializer_list" | "valarray" | "queue" | "stack" | "priority_queue" => Seq,
            "map" | "unordered_map" | "multimap" | "unordered_multimap" => Map,
            "optional" => Opt,
            "shared_ptr" | "unique_ptr" | "weak_ptr" | "reference_wrapper" | "auto_ptr" => Ptr,
            "pair" => Pair,
            "future" | "shared_future" => Fut,
            _ => return None,
        },
        "csharp" => match name {
            "List" | "IList" | "IEnumerable" | "ICollection" | "IReadOnlyList" | "IReadOnlyCollection" | "HashSet"
            | "ISet" | "SortedSet" | "Queue" | "Stack" | "LinkedList" | "IQueryable" | "IOrderedEnumerable"
            | "IOrderedQueryable" | "ImmutableList" | "ImmutableArray" | "Collection" | "ObservableCollection"
            | "ReadOnlyCollection" | "ConcurrentBag" | "ConcurrentQueue" | "ConcurrentStack" | "BlockingCollection"
            | "IAsyncEnumerable" | "Span" | "ReadOnlySpan" | "Memory" | "ReadOnlyMemory" => Seq,
            "Dictionary" | "IDictionary" | "IReadOnlyDictionary" | "SortedDictionary" | "SortedList"
            | "ConcurrentDictionary" | "ImmutableDictionary" => Map,
            "Task" | "ValueTask" => Fut,
            "Lazy" => Ptr,
            "KeyValuePair" => Pair,
            _ => return None,
        },
        "js" => match name {
            "Set" | "ReadonlySet" | "WeakSet" | "Iterable" | "IterableIterator" | "Iterator" | "Generator"
            | "AsyncIterable" | "AsyncIterableIterator" | "AsyncGenerator" => Seq,
            "Map" | "ReadonlyMap" | "WeakMap" | "Record" => Map,
            "Promise" | "PromiseLike" => Fut,
            _ => return None,
        },
        "go" => match name {
            "map" => Map,
            "chan" => Seq,
            _ => return None,
        },
        "python" => match name {
            "list" | "set" | "deque" => Seq,
            "dict" => Map,
            "Awaitable" | "Coroutine" => Fut,
            _ => return None,
        },
        _ => return None,
    };
    Some(k)
}

fn arg(t: &Ty, i: usize) -> Option<Ty> {
    t.args.get(i).cloned()
}

fn iter_of(item: Ty) -> Ty {
    Ty::of(ITER, vec![item])
}

fn pair(a: Ty, b: Ty) -> Ty {
    Ty::of("()", vec![a, b])
}

// Go interfaces of the standard library's a project's types satisfy without saying so, each with the methods it
// asks for, written as `Func::sig` writes a signature. Only those whose name is theirs alone: a use of a type is
// read by its last name, so `io.Reader` would be `bufio.Reader` too - a type, whose `Read` is its own - and a call
// on one would be taken for one any of the project's readers may answer.
const GO_INTERFACES: &[(&str, &[(&str, &str)])] = &[
    ("error", &[("Error", "()(string)")]),
    ("Stringer", &[("String", "()(string)")]),
    ("GoStringer", &[("GoString", "()(string)")]),
    ("Closer", &[("Close", "()(error)")]),
    ("ReadCloser", &[("Read", "([]byte)(int,error)"), ("Close", "()(error)")]),
    ("WriteCloser", &[("Write", "([]byte)(int,error)"), ("Close", "()(error)")]),
    ("ReadWriteCloser", &[("Read", "([]byte)(int,error)"), ("Write", "([]byte)(int,error)"), ("Close", "()(error)")]),
];

// The methods an interface of the library's asks for, by name and signature - see `GO_INTERFACES`
pub fn interface(fam: &str, name: &str) -> Option<&'static [(&'static str, &'static str)]> {
    match fam {
        "go" => GO_INTERFACES.iter().find(|(n, _)| *n == name).map(|(_, methods)| *methods),
        _ => None,
    }
}

// every interface of the library's `interface` describes
pub fn interfaces(fam: &str) -> impl Iterator<Item = &'static str> {
    let listed: &'static [(&str, &[(&str, &str)])] = if fam == "go" { GO_INTERFACES } else { &[] };
    listed.iter().map(|(n, _)| *n)
}

// Is this a type the model describes - one whose methods are the library's, not the project's?
pub fn knows(fam: &str, name: &str) -> bool {
    kind(fam, name).is_some() || name == OPAQUE || name == "()"
}

// A pointer-like type that does not say what it points at - `Arc::new(x)` read as a bare `Arc`: a call on it may
// be the pointee's, which nothing written names
pub fn unsaid_pointee(fam: &str, t: &Ty) -> bool {
    t.args.is_empty() && (matches!(kind(fam, &t.name), Some(Kind::Ptr)) || (fam == "c" && kind(fam, &t.name) == Some(Kind::Opt)))
}

// The value a pointer-like type stands for, whose methods a call on it reaches: `Box<T>`, `Arc<T>`, a c++
// `shared_ptr<T>` or `optional<T>`, a lock's guard
pub fn deref(fam: &str, t: &Ty) -> Option<Ty> {
    match kind(fam, &t.name)? {
        Kind::Ptr => arg(t, 0),
        Kind::Opt if fam == "c" => arg(t, 0),
        _ => None,
    }
}

// What iterating `t` hands out: the item of a sequence, what an option holds, a map's key and value - as each
// language's loop over it does
pub fn elem(fam: &str, t: &Ty) -> Option<Ty> {
    match kind(fam, &t.name)? {
        Kind::Seq | Kind::Opt | Kind::Res => arg(t, 0),
        // a promise's callback is handed its value
        Kind::Fut => payload(fam, t),
        Kind::Map => {
            let (k, v) = (arg(t, 0)?, arg(t, 1)?);
            match fam {
                "rust" | "js" => Some(pair(k, v)),
                "c" => Some(Ty::of("pair", vec![k, v])),
                "csharp" => Some(Ty::of("KeyValuePair", vec![k, v])),
                // python iterates a dict's keys
                "python" => Some(k),
                _ => None,
            }
        }
        _ => None,
    }
}

// What indexing `t` reaches: an item of a sequence, a map's value
pub fn index(fam: &str, t: &Ty) -> Option<Ty> {
    match kind(fam, &t.name) {
        Some(Kind::Seq) => arg(t, 0),
        Some(Kind::Map) => arg(t, 1),
        // a tuple's items are one type only when they all are
        None if t.name == "()" => {
            let first = t.args.first()?;
            t.args.iter().all(|a| a == first).then(|| first.clone())
        }
        _ => None,
    }
}

// What `?`, `.await`, `await` reach: the value an option, result or promise carries
pub fn payload(fam: &str, t: &Ty) -> Option<Ty> {
    match kind(fam, &t.name)? {
        Kind::Opt | Kind::Res => arg(t, 0),
        // a spawned task hands back its value or the panic that ended it
        Kind::Fut if t.name == "JoinHandle" => Some(Ty::of("Result", vec![arg(t, 0)?])),
        // python's `Coroutine[Yield, Send, Return]` returns its last
        Kind::Fut if t.name == "Coroutine" => t.args.last().cloned(),
        Kind::Fut => arg(t, 0),
        _ => None,
    }
}

// A library type's field: a tuple's `.0`, a pair's `first`, a task's `Result`
pub fn field(fam: &str, t: &Ty, name: &str) -> Option<Ty> {
    if t.name == "()" {
        let i: usize = match name.strip_prefix("Item") {
            Some(n) => n.parse::<usize>().ok()?.checked_sub(1)?,
            None => name.parse().ok()?,
        };
        return arg(t, i);
    }
    match (kind(fam, &t.name)?, name) {
        (Kind::Pair, "first" | "Key") => arg(t, 0),
        (Kind::Pair, "second" | "Value") => arg(t, 1),
        (Kind::Fut, "Result") if fam == "csharp" => arg(t, 0),
        (Kind::Ptr, "Value") if fam == "csharp" => arg(t, 0),
        (Kind::Map, "Values") if fam == "csharp" => Some(Ty::of("IEnumerable", vec![arg(t, 1)?])),
        (Kind::Map, "Keys") if fam == "csharp" => Some(Ty::of("IEnumerable", vec![arg(t, 0)?])),
        _ => None,
    }
}

// What a library type's method returns. `None`: the model has nothing for it - a pointer leaves the method to
// what it points at (`deref`), and anything else is the caller's to settle.
pub fn method(fam: &str, t: &Ty, name: &str) -> Option<Lib> {
    let k = kind(fam, &t.name)?;
    match fam {
        "rust" => rust(k, t, name),
        "c" => cpp(k, t, name),
        "csharp" => csharp(k, t, name),
        "js" => js(k, t, name),
        "python" => python(k, t, name),
        _ => None,
    }
}

fn returns(t: Option<Ty>) -> Option<Lib> {
    Some(t.map_or(Lib::Unknown, Lib::Returns))
}

fn rust(k: Kind, t: &Ty, name: &str) -> Option<Lib> {
    let e = arg(t, 0);
    let opt = |x: Option<Ty>| x.map(|x| Ty::of("Option", vec![x]));
    let res = |x: Option<Ty>| x.map(|x| Ty::of("Result", vec![x]));
    let same = Some(Lib::Returns(t.clone()));
    match k {
        Kind::Seq => match name {
            "iter" | "iter_mut" | "into_iter" | "drain" | "filter" | "skip" | "take" | "rev" | "chain" | "cloned"
            | "copied" | "peekable" | "skip_while" | "take_while" | "inspect" | "step_by" | "fuse" | "cycle"
            | "by_ref" | "sorted" | "sorted_by" | "sorted_by_key" | "unique" | "into_values" => returns(e.map(iter_of)),
            "first" | "last" | "get" | "get_mut" | "pop" | "pop_front" | "pop_back" | "front" | "back" | "first_mut"
            | "last_mut" | "next" | "next_back" | "nth" | "nth_back" | "max" | "min" | "max_by" | "min_by"
            | "max_by_key" | "min_by_key" | "find" | "peek" | "reduce" | "choose" => returns(opt(e)),
            "clone" | "to_vec" | "to_owned" => match t.name.as_str() {
                "[]" | ITER => returns(e.map(|e| Ty::of("Vec", vec![e]))),
                _ => same,
            },
            "enumerate" => returns(e.map(|e| iter_of(pair(Ty::named("usize"), e)))),
            "remove" | "swap_remove" if t.name == "Vec" => returns(e),
            "remove" if t.name == "VecDeque" => returns(opt(e)),
            "windows" | "chunks" | "chunks_exact" | "rchunks" | "split" => {
                returns(e.map(|e| iter_of(Ty::of("[]", vec![e]))))
            }
            "sum" | "product" => returns(e),
            "map" | "filter_map" | "flat_map" | "scan" | "map_while" | "flatten" | "collect" | "fold" | "try_fold"
            | "zip" | "split_first" | "split_last" | "partition" | "unzip" | "group_by" | "chunk_by" => Some(Lib::Unknown),
            "len" | "is_empty" | "contains" | "push" | "push_back" | "push_front" | "insert" | "extend" | "clear"
            | "retain" | "retain_mut" | "truncate" | "sort" | "sort_by" | "sort_by_key" | "sort_unstable"
            | "sort_unstable_by" | "sort_unstable_by_key" | "dedup" | "dedup_by_key" | "dedup_by" | "reverse"
            | "any" | "all" | "count" | "position" | "rposition" | "for_each" | "try_for_each" | "join" | "concat"
            | "binary_search" | "binary_search_by" | "binary_search_by_key" | "starts_with" | "ends_with"
            | "capacity" | "reserve" | "shrink_to_fit" | "swap" | "fill" | "resize" | "append" | "split_off"
            | "as_slice" | "as_ptr" | "is_sorted" | "eq" | "ne" | "cmp" | "partial_cmp" | "hash" | "fmt"
            | "is_subset" | "is_superset" | "is_disjoint" | "into_boxed_slice" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Map => {
            let (key, value) = (arg(t, 0), arg(t, 1));
            match name {
                "get" | "get_mut" | "remove" | "insert" => returns(opt(value)),
                "values" | "values_mut" | "into_values" => returns(value.map(iter_of)),
                "keys" | "into_keys" => returns(key.map(iter_of)),
                "iter" | "iter_mut" | "into_iter" | "drain" | "range" | "range_mut" => {
                    returns(key.zip(value).map(|(k, v)| iter_of(pair(k, v))))
                }
                "entry" => returns(key.zip(value).map(|(k, v)| Ty::of(ENTRY, vec![k, v]))),
                "first_key_value" | "last_key_value" | "pop_first" | "pop_last" | "get_key_value" => {
                    returns(opt(key.zip(value).map(|(k, v)| pair(k, v))))
                }
                "clone" => same,
                "len" | "is_empty" | "contains_key" | "clear" | "extend" | "retain" | "reserve" | "capacity"
                | "eq" | "fmt" => Some(Lib::Opaque),
                _ => None,
            }
        }
        Kind::Entry => match name {
            "or_default" | "or_insert" | "or_insert_with" | "or_insert_with_key" => returns(arg(t, 1)),
            "and_modify" => same,
            "key" => returns(e),
            _ => None,
        },
        Kind::Opt => match name {
            "unwrap" | "expect" | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else" | "unwrap_unchecked"
            | "get_or_insert" | "get_or_insert_with" | "insert" => returns(e),
            "as_ref" | "as_mut" | "as_deref" | "as_deref_mut" | "cloned" | "copied" | "take" | "replace" | "filter"
            | "or" | "or_else" | "xor" | "inspect" | "clone" => same,
            "iter" | "iter_mut" | "into_iter" => returns(e.map(iter_of)),
            "ok_or" | "ok_or_else" => returns(res(e)),
            "map" | "and_then" | "map_or" | "map_or_else" | "zip" | "flatten" | "transpose" | "and" => {
                Some(Lib::Unknown)
            }
            "is_some" | "is_none" | "is_some_and" | "is_none_or" | "eq" | "ne" | "fmt" | "hash" | "cmp" => {
                Some(Lib::Opaque)
            }
            _ => None,
        },
        Kind::Res => match name {
            "unwrap" | "expect" | "unwrap_or" | "unwrap_or_default" | "unwrap_or_else" | "unwrap_unchecked" => {
                returns(e)
            }
            "ok" => returns(opt(e)),
            "err" => returns(opt(arg(t, 1))),
            "unwrap_err" | "expect_err" => returns(arg(t, 1)),
            "as_ref" | "as_mut" | "map_err" | "or_else" | "or" | "context" | "with_context" | "inspect"
            | "inspect_err" | "cloned" | "copied" | "as_deref" | "clone" => same,
            "iter" | "into_iter" => returns(e.map(iter_of)),
            "map" | "and_then" | "map_or" | "map_or_else" | "and" | "transpose" => Some(Lib::Unknown),
            "is_ok" | "is_err" | "is_ok_and" | "is_err_and" | "eq" | "fmt" => Some(Lib::Opaque),
            _ => None,
        },
        // a future is awaited, not called
        Kind::Fut => None,
        // what `Rc` and its kin define themselves; anything else is the pointee's
        Kind::Ptr => match name {
            "clone" => same,
            "downgrade" => returns(e.map(|e| Ty::of("Weak", vec![e]))),
            _ => None,
        },
        Kind::Cell => {
            let guard = |x: Option<Ty>| x.map(|x| Ty::of(GUARD, vec![x]));
            match (t.name.as_str(), name) {
                ("Mutex" | "RwLock", "lock" | "try_lock" | "read" | "try_read" | "write" | "try_write") => {
                    returns(res(guard(e)))
                }
                ("Mutex" | "RwLock", "into_inner" | "get_mut") => returns(res(e)),
                ("RefCell", "borrow" | "borrow_mut") => returns(guard(e)),
                ("RefCell", "try_borrow" | "try_borrow_mut") => returns(res(guard(e))),
                ("RefCell" | "Cell", "into_inner" | "take" | "replace" | "get_mut" | "get") => returns(e),
                ("OnceCell" | "OnceLock", "get" | "get_mut" | "into_inner" | "take") => returns(opt(e)),
                ("OnceCell" | "OnceLock", "get_or_init") => returns(e),
                ("Weak", "upgrade") => returns(opt(e.map(|e| Ty::of("Rc", vec![e])))),
                _ => Some(Lib::Opaque),
            }
        }
        Kind::Pair => None,
    }
}

fn cpp(k: Kind, t: &Ty, name: &str) -> Option<Lib> {
    let e = arg(t, 0);
    match k {
        Kind::Seq => match name {
            "at" | "front" | "back" | "top" | "data" => returns(e),
            "begin" | "end" | "cbegin" | "cend" | "rbegin" | "rend" | "find" | "insert" | "erase" | "emplace"
            | "lower_bound" | "upper_bound" => Some(Lib::Unknown),
            "size" | "empty" | "push_back" | "push_front" | "pop_back" | "pop_front" | "push" | "pop" | "clear"
            | "reserve" | "resize" | "emplace_back" | "emplace_front" | "count" | "contains" | "capacity"
            | "shrink_to_fit" | "swap" | "assign" | "fill" | "max_size" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Map => match name {
            "at" => returns(arg(t, 1)),
            "begin" | "end" | "find" | "insert" | "emplace" | "try_emplace" | "erase" | "lower_bound" | "upper_bound"
            | "equal_range" => Some(Lib::Unknown),
            "size" | "empty" | "count" | "contains" | "clear" | "swap" | "max_size" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Opt => match name {
            "value" | "value_or" => returns(e),
            "has_value" | "reset" | "emplace" | "swap" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Ptr => match (t.name.as_str(), name) {
            ("weak_ptr", "lock") => returns(e.map(|e| Ty::of("shared_ptr", vec![e]))),
            (_, "get") => returns(e),
            (_, "reset" | "release" | "use_count" | "swap" | "expired" | "unique" | "owner_before") => {
                Some(Lib::Opaque)
            }
            _ => None,
        },
        Kind::Fut => match name {
            "get" => returns(e),
            "wait" | "valid" | "wait_for" | "wait_until" | "share" => Some(Lib::Opaque),
            _ => None,
        },
        _ => None,
    }
}

fn csharp(k: Kind, t: &Ty, name: &str) -> Option<Lib> {
    let e = arg(t, 0);
    let seq = |x: Option<Ty>| x.map(|x| Ty::of("IEnumerable", vec![x]));
    match k {
        Kind::Seq => match name {
            "First" | "FirstOrDefault" | "Last" | "LastOrDefault" | "Single" | "SingleOrDefault" | "ElementAt"
            | "ElementAtOrDefault" | "Find" | "FindLast" | "Dequeue" | "Pop" | "Peek" | "Max" | "Min" | "MaxBy"
            | "MinBy" | "TryDequeue" | "TryPop" | "TryPeek" => returns(e),
            "Where" | "OrderBy" | "OrderByDescending" | "ThenBy" | "ThenByDescending" | "Skip" | "Take"
            | "SkipWhile" | "TakeWhile" | "SkipLast" | "TakeLast" | "Reverse" | "Distinct" | "DistinctBy" | "ToList"
            | "ToArray" | "AsEnumerable" | "AsQueryable" | "Concat" | "Union" | "Intersect" | "Except" | "FindAll"
            | "GetRange" | "ToHashSet" | "Append" | "Prepend" | "DefaultIfEmpty" | "UnionBy" | "ExceptBy"
            | "IntersectBy" | "AsReadOnly" | "ToImmutableList" | "ToImmutableArray" | "Order" | "OrderDescending" => {
                returns(seq(e))
            }
            "Select" | "SelectMany" | "GroupBy" | "ToDictionary" | "ToLookup" | "Zip" | "Join" | "GroupJoin"
            | "Aggregate" | "Cast" | "OfType" | "Chunk" => Some(Lib::Unknown),
            "Count" | "LongCount" | "Any" | "All" | "Contains" | "Add" | "AddRange" | "Remove" | "RemoveAt"
            | "RemoveAll" | "Clear" | "IndexOf" | "Insert" | "ForEach" | "Sort" | "Exists" | "TrueForAll"
            | "Enqueue" | "Push" | "Sum" | "Average" | "SequenceEqual" | "CopyTo" | "FindIndex" | "Equals"
            | "GetHashCode" | "ToString" | "GetEnumerator" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Map => match name {
            "GetValueOrDefault" | "GetOrAdd" | "AddOrUpdate" => returns(arg(t, 1)),
            "ContainsKey" | "ContainsValue" | "TryGetValue" | "Add" | "Remove" | "TryAdd" | "TryRemove" | "Clear"
            | "Count" | "Any" | "Equals" | "ToString" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Fut => match name {
            "ConfigureAwait" => Some(Lib::Returns(t.clone())),
            "Wait" | "Dispose" => Some(Lib::Opaque),
            "ContinueWith" | "GetAwaiter" => Some(Lib::Unknown),
            _ => None,
        },
        _ => None,
    }
}

fn js(k: Kind, t: &Ty, name: &str) -> Option<Lib> {
    let e = arg(t, 0);
    let arr = |x: Option<Ty>| x.map(|x| Ty::of("[]", vec![x]));
    match k {
        Kind::Seq => match name {
            "find" | "findLast" | "at" | "pop" | "shift" => returns(e),
            "filter" | "slice" | "concat" | "reverse" | "sort" | "splice" | "toSorted" | "toReversed" | "toSpliced"
            | "values" => returns(arr(e)),
            "entries" => returns(e.map(|e| Ty::of("[]", vec![pair(Ty::named("number"), e)]))),
            "map" | "flatMap" | "reduce" | "reduceRight" | "flat" => Some(Lib::Unknown),
            "forEach" | "some" | "every" | "includes" | "indexOf" | "lastIndexOf" | "join" | "push" | "unshift"
            | "fill" | "findIndex" | "findLastIndex" | "keys" | "has" | "add" | "delete" | "clear" | "toString" => {
                Some(Lib::Opaque)
            }
            _ => None,
        },
        Kind::Map => {
            let (key, value) = (arg(t, 0), arg(t, 1));
            match name {
                "get" => returns(value),
                "values" => returns(arr(value)),
                "keys" => returns(arr(key)),
                "entries" => returns(key.zip(value).map(|(k, v)| Ty::of("[]", vec![pair(k, v)]))),
                "has" | "set" | "delete" | "clear" | "forEach" => Some(Lib::Opaque),
                _ => None,
            }
        }
        Kind::Fut => match name {
            "catch" | "finally" => Some(Lib::Returns(t.clone())),
            "then" => Some(Lib::Unknown),
            _ => None,
        },
        _ => None,
    }
}

fn python(k: Kind, t: &Ty, name: &str) -> Option<Lib> {
    let e = arg(t, 0);
    match k {
        Kind::Seq => match name {
            "pop" | "popleft" => returns(e),
            "copy" => Some(Lib::Returns(t.clone())),
            "append" | "extend" | "insert" | "remove" | "clear" | "sort" | "reverse" | "index" | "count" | "add"
            | "discard" | "update" | "appendleft" => Some(Lib::Opaque),
            _ => None,
        },
        Kind::Map => {
            let (key, value) = (arg(t, 0), arg(t, 1));
            match name {
                "get" | "pop" | "setdefault" => returns(value),
                "values" => returns(value.map(|v| Ty::of("list", vec![v]))),
                "keys" => returns(key.map(|k| Ty::of("list", vec![k]))),
                "items" => returns(key.zip(value).map(|(k, v)| Ty::of("list", vec![pair(k, v)]))),
                "copy" => Some(Lib::Returns(t.clone())),
                "update" | "clear" | "popitem" => Some(Lib::Opaque),
                _ => None,
            }
        }
        _ => None,
    }
}

// What a function of the standard library - or of a dependency every rust project leans on - returns, where its
// signature names no type of the caller's: `fs::read_to_string` an `io::Result<String>`, `env::var_os` an
// `Option<OsString>`. A generic one (`mem::take`, `serde_json::from_str`) is not listed: what it returns is its
// argument's or its caller's to say.
pub fn function(fam: &str, path: &str) -> Option<Ty> {
    if fam != "rust" {
        return None;
    }
    let mut segs = path.rsplit("::");
    let name = segs.next()?;
    let module = segs.next()?;
    let lib = || Ty::named(OPAQUE);
    let res = |t: Ty| Ty::of("Result", vec![t]);
    let t = match (module, name) {
        ("fs", "read_to_string" | "metadata" | "symlink_metadata" | "canonicalize" | "read_link" | "read") => res(lib()),
        (
            "fs",
            "write" | "create_dir" | "create_dir_all" | "remove_file" | "remove_dir" | "remove_dir_all" | "rename"
            | "copy" | "hard_link" | "set_permissions",
        ) => res(Ty::named("()")),
        ("fs", "read_dir") => res(iter_of(res(lib()))),
        ("File", "open" | "create" | "create_new") | ("OpenOptions", "new") => res(lib()),
        ("env", "var" | "current_dir" | "current_exe" | "home_dir") => res(lib()),
        ("env", "var_os") => Ty::of("Option", vec![lib()]),
        ("env", "args" | "args_os" | "vars" | "vars_os" | "split_paths") => iter_of(lib()),
        ("env", "temp_dir" | "join_paths") => lib(),
        ("String", "new" | "from" | "with_capacity" | "from_utf8_lossy") => lib(),
        ("String", "from_utf8") => res(lib()),
        ("Instant" | "SystemTime", "now") | ("Path" | "PathBuf", "new" | "from") | ("Command", "new") => lib(),
        ("io", "stdin" | "stdout" | "stderr" | "sink" | "empty") => lib(),
        ("serde_json", "to_string" | "to_string_pretty" | "to_vec" | "to_vec_pretty" | "to_value") => res(lib()),
        _ => return None,
    };
    Some(t)
}

// Which parameters of a closure handed to `method` take what its receiver holds: `xs.map(|x| ..)`'s `x`,
// `xs.sort_by(|a, b| ..)`'s both, `xs.fold(0, |acc, x| ..)`'s second
pub fn item_params(fam: &str, method: &str) -> &'static [usize] {
    match fam {
        "rust" => match method {
            "map" | "filter" | "for_each" | "any" | "all" | "find" | "position" | "rposition" | "filter_map"
            | "flat_map" | "inspect" | "take_while" | "skip_while" | "map_while" | "max_by_key" | "min_by_key"
            | "sort_by_key" | "sort_unstable_by_key" | "sort_by_cached_key" | "retain" | "retain_mut" | "partition"
            | "find_map" | "is_some_and" | "is_ok_and" | "is_none_or" | "and_then" | "map_or" | "map_or_else"
            | "try_for_each" | "dedup_by_key" | "binary_search_by" | "binary_search_by_key" | "chunk_by"
            | "group_by" | "count_by" | "sorted_by_key" | "unique_by" => &[0],
            "sort_by" | "sort_unstable_by" | "max_by" | "min_by" | "dedup_by" | "is_sorted_by" | "cmp_by"
            | "eq_by" | "partial_cmp_by" | "sorted_by" => &[0, 1],
            "fold" | "try_fold" | "rfold" | "scan" => &[1],
            _ => &[],
        },
        "js" => match method {
            "forEach" | "map" | "filter" | "find" | "findIndex" | "findLast" | "findLastIndex" | "some" | "every"
            | "flatMap" | "then" => &[0],
            "sort" | "toSorted" => &[0, 1],
            "reduce" | "reduceRight" => &[1],
            _ => &[],
        },
        "csharp" => match method {
            "Select" | "Where" | "First" | "FirstOrDefault" | "Last" | "LastOrDefault" | "Single"
            | "SingleOrDefault" | "Any" | "All" | "Count" | "Sum" | "Max" | "Min" | "Average" | "OrderBy"
            | "OrderByDescending" | "ThenBy" | "ThenByDescending" | "GroupBy" | "ToDictionary" | "ToLookup"
            | "ForEach" | "Find" | "FindAll" | "FindIndex" | "FindLast" | "Exists" | "RemoveAll" | "TrueForAll"
            | "SelectMany" | "TakeWhile" | "SkipWhile" | "DistinctBy" | "MaxBy" | "MinBy" => &[0],
            "Sort" => &[0, 1],
            "Aggregate" => &[1],
            _ => &[],
        },
        _ => &[],
    }
}
