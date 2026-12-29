//! The driver tools an agent token may call: the desktop tools a default session (no DevTools) runs, pinned from the
//! driver's own `tools/list` in `tools.json` (from the release the agent image pins; `scripts/tools.py` writes it).
//! The agents end-to-end test fails when the live driver's definitions of them differ. One of them the driver no longer
//! has: `hotkey`, which the admin keeps for the agents written for it and sends as the `press_key` it is (see
//! [`as_driver`]).

use std::sync::LazyLock;

use serde_json::{Map, Value};

/// The largest request body a tool call may send, to the agent API and to `/mcp`: no pinned argument has a `maxLength`,
/// and this fits a text to type of 65,536 code points (far more than the display types at once) written as JSON may
/// write each, two `\u` escapes of a surrogate pair (12 bytes), with room for the other arguments and the MCP envelope.
pub const BODY_LIMIT: usize = 1024 * 1024;

static SNAPSHOT: LazyLock<Vec<Value>> = LazyLock::new(|| {
    let file: Value = serde_json::from_str(include_str!("tools.json")).expect("tools.json is JSON");
    file["tools"].as_array().expect("tools.json lists tools").clone()
});

/// Each tool as the driver defines it: `name`, `description`, `inputSchema` and `annotations`.
pub fn driver() -> &'static [Value] {
    &SNAPSHOT
}

pub fn known(name: &str) -> bool {
    SNAPSHOT.iter().any(|t| t["name"] == name)
}

/// The tool and arguments a call is sent to the driver as: a `hotkey` as the `press_key` it is, with the last of its
/// `keys` as the key and the others before any `modifiers` it names, alone or as a batch's step (in each form the
/// driver reads one: `{tool, args}`, `{tool, ...args}`, `{hotkey: args}`). Any other call, and a `hotkey` whose `keys`
/// are not names, goes as it came (the driver then says what it lacks).
pub fn as_driver(tool: &str, mut arguments: Value) -> (String, Value) {
    match tool {
        "hotkey" => {
            if let Value::Object(map) = &mut arguments {
                pressed(map);
            }
            ("press_key".to_owned(), arguments)
        }
        "run_steps" => {
            let steps = arguments.get_mut("steps").and_then(Value::as_array_mut).into_iter().flatten();
            for step in steps.filter_map(Value::as_object_mut) {
                if step.get("tool").and_then(Value::as_str) == Some("hotkey") {
                    step.insert("tool".to_owned(), "press_key".into());
                    match step.get_mut("args") {
                        Some(Value::Object(args)) => pressed(args),
                        _ => pressed(step),
                    }
                } else if !step.contains_key("tool")
                    && let Some(mut args) = step.remove("hotkey")
                {
                    if let Value::Object(map) = &mut args {
                        pressed(map);
                    }
                    step.insert("press_key".to_owned(), args);
                }
            }
            (tool.to_owned(), arguments)
        }
        _ => (tool.to_owned(), arguments),
    }
}

/// A `hotkey`'s arguments as `press_key`'s: its `keys`, when they are names, as the key and its modifiers.
fn pressed(arguments: &mut Map<String, Value>) {
    let Some(Value::Array(keys)) = arguments.get("keys") else { return };
    let Some(names) = keys.iter().map(Value::as_str).collect::<Option<Vec<&str>>>() else { return };
    let Some((key, held)) = names.split_last() else { return };
    let mut modifiers: Vec<Value> = held.iter().map(|&name| name.into()).collect();
    match arguments.get("modifiers") {
        Some(Value::Array(more)) => modifiers.extend(more.iter().cloned()),
        Some(_) => return,
        None => {}
    }
    let key = Value::from(*key);
    arguments.remove("keys");
    arguments.insert("key".to_owned(), key);
    if !modifiers.is_empty() {
        arguments.insert("modifiers".to_owned(), modifiers.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_holds_desktop_tools_only_each_with_an_object_schema() {
        assert!(known("click") && known("get_desktop_state") && !known("browser_navigate") && !known("launch_app"));
        for tool in driver() {
            let name = tool["name"].as_str().expect("a name");
            assert!(!name.starts_with("browser_"), "{name} needs DevTools");
            assert_eq!(tool["inputSchema"]["type"], "object", "{name}");
            assert!(tool["description"].is_string(), "{name}");
        }
    }

    #[test]
    fn a_hotkey_goes_to_the_driver_as_the_press_key_it_is_alone_and_in_a_batch() {
        use serde_json::json;
        let sent = |tool: &str, arguments: Value| as_driver(tool, arguments);
        assert_eq!(
            sent("hotkey", json!({"keys": ["ctrl", "shift", "t"], "pid": 7, "window_id": 2})),
            ("press_key".to_owned(), json!({"key": "t", "modifiers": ["ctrl", "shift"], "pid": 7, "window_id": 2}))
        );
        // The release before took `key` and `modifiers` too, and both at once.
        assert_eq!(
            sent("hotkey", json!({"key": "l", "modifiers": ["ctrl"]})).1,
            json!({"key": "l", "modifiers": ["ctrl"]})
        );
        assert_eq!(
            sent("hotkey", json!({"keys": ["ctrl", "a"], "modifiers": ["alt"]})).1["modifiers"],
            json!(["ctrl", "alt"])
        );
        // Keys that are not names go as they came, for the driver to refuse.
        assert_eq!(sent("hotkey", json!({"keys": ["ctrl", 1]})).1, json!({"keys": ["ctrl", 1]}));
        assert_eq!(sent("hotkey", json!({"keys": []})).1, json!({"keys": []}));
        let batch = json!({"steps": [
            {"tool": "hotkey", "args": {"keys": ["ctrl", "l"]}},
            {"tool": "hotkey", "keys": ["ctrl", "c"], "pid": 3},
            {"hotkey": {"keys": ["ctrl", "v"]}},
            {"tool": "type_text", "args": {"text": "keys"}},
            {"press_key": {"key": "enter"}},
        ], "pid": 3});
        assert_eq!(
            sent("run_steps", batch),
            (
                "run_steps".to_owned(),
                json!({"steps": [
                {"tool": "press_key", "args": {"key": "l", "modifiers": ["ctrl"]}},
                {"tool": "press_key", "key": "c", "modifiers": ["ctrl"], "pid": 3},
                {"press_key": {"key": "v", "modifiers": ["ctrl"]}},
                {"tool": "type_text", "args": {"text": "keys"}},
                {"press_key": {"key": "enter"}},
            ], "pid": 3})
            )
        );
        assert_eq!(sent("click", json!({"keys": ["a"]})), ("click".to_owned(), json!({"keys": ["a"]})));
    }

    #[test]
    fn the_body_limit_fits_the_largest_pinned_argument_written_as_escapes() {
        fn longest(schema: &Value) -> u64 {
            let own = schema.get("maxLength").and_then(Value::as_u64).unwrap_or(0);
            let nested = match schema {
                Value::Object(map) => map.values().map(longest).max(),
                Value::Array(items) => items.iter().map(longest).max(),
                _ => None,
            };
            own.max(nested.unwrap_or(0))
        }
        let longest = driver().iter().map(|t| longest(&t["inputSchema"])).max().unwrap();
        assert!(longest as usize * 12 + 64 * 1024 <= BODY_LIMIT, "{longest}");
    }
}
