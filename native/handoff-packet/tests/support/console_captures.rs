//! Named exemption for `memory-console.json`, whose captures stay as they are: they are from
//! before `mir memory query` refused a limit outside 1 to 1000 and named that in its help, and
//! before `mir memory insert` took the method of a fact.
use serde_json::{Value, json};

#[allow(dead_code)]
#[path = "parent_help.rs"]
mod parent_help;

pub fn current(mut data: Value) -> Value {
    let line = data["cases"]["query.bad-int"]["stderr"].as_str().unwrap();
    let line = line.replace("invalid int value: 'nope'", "must be from 1 to 1000");
    for (name, case) in data["cases"].as_object_mut().unwrap() {
        for stream in ["stdout", "stderr"] {
            case[stream] = parent_help::memory(case[stream].as_str().unwrap()).into();
        }
        match name.as_str() {
            // A negative limit was none, which gives the answer of the highest one.
            "query.history" | "query.unicode-integer" => {
                for arg in case["argv"].as_array_mut().unwrap() {
                    if *arg == "-1" || *arg == "-\u{663}" {
                        *arg = json!("1000");
                    }
                }
            }
            "query.zero" | "query.overflow" => {
                case["exit"] = json!(2);
                case["stdout"] = json!("");
                case["stderr"] = json!(line);
            }
            _ => (),
        }
    }
    data
}
