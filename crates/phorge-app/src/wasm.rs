//! In-process WebAssembly plugins (wasmi interpreter, sandboxed: no files,
//! network or clock; every call has an instruction budget).
//!
//! ABI. The module exports `memory`, `alloc(len: i32) -> i32` and
//! `call(event_ptr, event_len, input_ptr, input_len: i32) -> i64`. Phorge
//! allocates once per call, writes the event name and then the input JSON,
//! and calls `call`, which returns `(out_ptr << 32) | out_len` pointing at
//! a JSON answer (length 0 means "nothing to do"). The module may import
//! `phorge.log(ptr: i32, len: i32)`.
//!
//! Events: `command:<id>`, `render:<panel>` and `click:<panel>:<action>`.
//! The input carries `file`, `selection`, `word`, `line`, `column`.
//! A command answers with any of `replace_selection`, `insert`, `notify`,
//! `output` (Run panel) and `open` (`{file, line}`); a render with
//! `{"items": [...]}` where an item is `{"type": "heading"|"text"|"code"|
//! "separator"|"button"|"link", "text", "label", "action", "file", "line"}`.

use std::path::Path;

use serde_json::Value;
use wasmi::{Caller, Config, Engine, Linker, Memory, Module, Store, TypedFunc};

/// Instructions allowed per call (a runaway plugin stops instead of
/// freezing the IDE).
const FUEL: u64 = 50_000_000;

struct Host {
    logs: Vec<String>,
}

pub struct WasmPlugin {
    store: Store<Host>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    call: TypedFunc<(i32, i32, i32, i32), i64>,
}

impl WasmPlugin {
    /// Loads a `.wasm` binary or a `.wat` text module.
    pub fn load(path: &Path) -> Result<Self, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let bytes = if path.extension().is_some_and(|e| e == "wat") {
            wat::parse_bytes(&bytes)
                .map_err(|e| format!("{}: {e}", path.display()))?
                .into_owned()
        } else {
            bytes
        };
        Self::from_bytes(&bytes).map_err(|e| format!("{}: {e}", path.display()))
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes).map_err(|e| e.to_string())?;
        let mut store = Store::new(&engine, Host { logs: Vec::new() });
        store.set_fuel(FUEL).map_err(|e| e.to_string())?;
        let mut linker = <Linker<Host>>::new(&engine);
        linker
            .func_wrap(
                "phorge",
                "log",
                |mut caller: Caller<'_, Host>, ptr: i32, len: i32| {
                    let Some(mem) = caller
                        .get_export("memory")
                        .and_then(wasmi::Extern::into_memory)
                    else {
                        return;
                    };
                    let mut buf = vec![0u8; len.clamp(0, 64 * 1024) as usize];
                    if mem.read(&caller, ptr as usize, &mut buf).is_ok() {
                        let line = String::from_utf8_lossy(&buf).into_owned();
                        caller.data_mut().logs.push(line);
                    }
                },
            )
            .map_err(|e| e.to_string())?;
        let instance = linker
            .instantiate(&mut store, &module)
            .and_then(|pre| pre.start(&mut store))
            .map_err(|e| e.to_string())?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("no exported `memory`")?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "alloc")
            .map_err(|e| format!("`alloc`: {e}"))?;
        let call = instance
            .get_typed_func::<(i32, i32, i32, i32), i64>(&store, "call")
            .map_err(|e| format!("`call`: {e}"))?;
        Ok(Self {
            store,
            memory,
            alloc,
            call,
        })
    }

    /// Sends an event; returns the plugin's JSON answer (`Null` if empty).
    pub fn call(&mut self, event: &str, input: &Value) -> Result<Value, String> {
        let input = input.to_string();
        let total = event.len() + input.len();
        let len = i32::try_from(total).map_err(|_| "input too large")?;
        self.store.set_fuel(FUEL).map_err(|e| e.to_string())?;
        let ptr = self.alloc.call(&mut self.store, len).map_err(trap)?;
        let at = usize::try_from(ptr).map_err(|_| "bad pointer from alloc")?;
        self.memory
            .write(&mut self.store, at, event.as_bytes())
            .map_err(|e| e.to_string())?;
        self.memory
            .write(&mut self.store, at + event.len(), input.as_bytes())
            .map_err(|e| e.to_string())?;
        let ev_len = event.len() as i32;
        let packed = self
            .call
            .call(&mut self.store, (ptr, ev_len, ptr + ev_len, len - ev_len))
            .map_err(trap)?;
        let (out_ptr, out_len) = (
            (packed as u64 >> 32) as usize,
            (packed as u64 & 0xffff_ffff) as usize,
        );
        if out_len == 0 {
            return Ok(Value::Null);
        }
        if out_len > 16 * 1024 * 1024 {
            return Err("answer too large".into());
        }
        let mut buf = vec![0u8; out_len];
        self.memory
            .read(&self.store, out_ptr, &mut buf)
            .map_err(|e| e.to_string())?;
        serde_json::from_slice(&buf).map_err(|e| format!("answer is not JSON: {e}"))
    }

    pub fn take_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.store.data_mut().logs)
    }
}

fn trap(e: wasmi::Error) -> String {
    let s = e.to_string();
    if s.contains("fuel") {
        "the plugin ran too long and was stopped".into()
    } else {
        s
    }
}

/// One item of a plugin panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelItem {
    Heading(String),
    Text(String),
    Code(String),
    Separator,
    Button {
        label: String,
        action: String,
    },
    Link {
        label: String,
        file: String,
        line: usize,
    },
}

pub fn panel_items(v: &Value) -> Vec<PanelItem> {
    let s = |i: &Value, k: &str| i[k].as_str().unwrap_or("").to_owned();
    v["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|i| {
            Some(match i["type"].as_str()? {
                "heading" => PanelItem::Heading(s(i, "text")),
                "text" => PanelItem::Text(s(i, "text")),
                "code" => PanelItem::Code(s(i, "text")),
                "separator" => PanelItem::Separator,
                "button" => PanelItem::Button {
                    label: s(i, "label"),
                    action: s(i, "action"),
                },
                "link" => PanelItem::Link {
                    label: s(i, "label"),
                    file: s(i, "file"),
                    line: i["line"].as_u64().unwrap_or(1) as usize,
                },
                _ => return None,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> WasmPlugin {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples/plugins/wasm-counter/plugin.wat");
        WasmPlugin::load(&dir).expect("example loads")
    }

    #[test]
    fn example_plugin_commands_and_panel() {
        let mut p = example();
        let input = serde_json::json!({ "selection": "x" });
        let v = p.call("render:counter", &input).unwrap();
        let items = panel_items(&v);
        assert!(
            items.contains(&PanelItem::Text("Clicked 0 times".into())),
            "{items:?}"
        );
        assert!(
            items
                .iter()
                .any(|i| matches!(i, PanelItem::Button { action, .. } if action == "inc"))
        );
        for _ in 0..12 {
            assert_eq!(p.call("click:counter:inc", &input).unwrap(), Value::Null);
        }
        let items = panel_items(&p.call("render:counter", &input).unwrap());
        assert!(
            items.contains(&PanelItem::Text("Clicked 12 times".into())),
            "{items:?}"
        );
        p.call("click:counter:reset", &input).unwrap();
        assert!(
            panel_items(&p.call("render:counter", &input).unwrap())
                .contains(&PanelItem::Text("Clicked 0 times".into()))
        );
        assert_eq!(
            p.call("command:todo", &input).unwrap()["replace_selection"],
            "// TODO: "
        );
        assert_eq!(
            p.call("command:hello", &input).unwrap()["notify"],
            "Hello from WebAssembly"
        );
        assert_eq!(p.call("command:unknown", &input).unwrap(), Value::Null);
        assert_eq!(p.take_logs(), vec!["counter reset".to_owned()]);
    }

    #[test]
    fn runaway_plugins_are_stopped() {
        let wat = r#"(module (memory (export "memory") 1)
            (func (export "alloc") (param i32) (result i32) i32.const 0)
            (func (export "call") (param i32 i32 i32 i32) (result i64) (loop br 0) i64.const 0))"#;
        let mut p = WasmPlugin::from_bytes(&wat::parse_str(wat).unwrap()).unwrap();
        let err = p.call("command:x", &Value::Null).unwrap_err();
        assert!(err.contains("too long"), "{err}");
        assert!(WasmPlugin::from_bytes(b"not wasm").is_err());
    }
}
