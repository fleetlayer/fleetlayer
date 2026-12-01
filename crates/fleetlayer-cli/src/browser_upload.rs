//! Attaching files through a shared browser. Playwright MCP's `browser_file_upload` sets a file input with
//! `DOM.setFileInputFiles`, which Chrome refuses from an extension ("Not allowed"), and the paths it takes are on the
//! machine running Playwright (the person's laptop), not the agent's. So the bridge on the agent's side answers it
//! differently: it reads the files here, and asks the browser to run a function on the input the caller names (its
//! `ref`) that builds the same files from their bytes and sets them on the input, as a drop would, firing its `input`
//! and `change` events.
//!
//! The page gets only the bytes the agent sent, under their file names: nothing on the person's laptop is read. The
//! function sets files only on the element named, a file input inside it, or the input a label names, never on any
//! other input of the page.

use base64::Engine as _;
use serde_json::{Value, json};

/// The tool this answers.
pub const TOOL: &str = "browser_file_upload";
/// The most bytes of files one call takes: they travel base64-encoded in one JSON line through the control plane.
const MOST: u64 = 15 << 20;

/// What the tool says it does, through a shared browser.
fn description(key: &str) -> String {
    format!(
        "Attach files from your machine to a file input of the person's browser (Fleetlayer's shared browser). Give \
         `paths` (files on your machine, 15 MB at most in all) and `{key}`: the file input from browser_snapshot, or \
         the button or label that holds it, with `element` saying what it is. Don't click the input or its button \
         first: no file chooser opens; the files are set on the input directly, and its change event fires."
    )
}

/// What the browser's `browser_evaluate` calls its element: `target` (Playwright MCP since late 2026), or `ref`
/// (earlier). Read from its `tools/list` answer.
pub fn element_key(answer: &Value) -> &'static str {
    let evaluate = answer
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .and_then(|t| t.iter().find(|t| t["name"] == "browser_evaluate"));
    match evaluate {
        Some(t) if t.pointer("/inputSchema/properties/ref").is_some() => "ref",
        _ => "target",
    }
}

/// `tools/list`'s answer with the tool described as this bridge answers it: `paths`, the element (by the name the
/// browser's other tools use) and `element`. Returns that name.
pub fn describe(answer: &mut Value) -> &'static str {
    let key = element_key(answer);
    let Some(tools) = answer.pointer_mut("/result/tools").and_then(Value::as_array_mut) else { return key };
    for t in tools.iter_mut().filter(|t| t["name"] == TOOL) {
        t["description"] = json!(description(key));
        let mut props = serde_json::Map::new();
        props.insert(
            "paths".into(),
            json!({"type": "array", "items": {"type": "string"},
            "description": "Files on your machine (absolute paths), attached in this order."}),
        );
        props.insert(
            key.into(),
            json!({"type": "string",
            "description": "The file input, or the button or label that holds it, from browser_snapshot."}),
        );
        props.insert(
            "element".into(),
            json!({"type": "string", "description": "What that element is, in a few words."}),
        );
        t["inputSchema"] = json!({"type": "object", "properties": props, "required": ["paths", key]});
    }
    key
}

/// A `browser_file_upload` call turned into the `browser_evaluate` call that does it, naming its element as `key`
/// says (`element_key`), or why it can't be done (the answer to give the caller). The caller may name the element
/// `target` or `ref`.
pub fn rewrite(call: &Value, key: &str) -> Result<Value, String> {
    let args = &call["params"]["arguments"];
    let Some(target) = ["target", "ref"].iter().find_map(|k| args[*k].as_str().filter(|r| !r.is_empty())) else {
        return Err(format!(
            "Give `{key}`: the file input from browser_snapshot (or the button or label that holds it). Through \
            Fleetlayer's shared browser no file chooser opens, so the files go straight onto that input."
        ));
    };
    let paths: Vec<&str> = args["paths"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    if paths.is_empty() {
        return Err("Give `paths`: the files on your machine to attach.".into());
    }
    let mut files = vec![];
    let mut total = 0u64;
    for p in paths {
        let path = std::path::Path::new(p);
        let meta = std::fs::metadata(path).map_err(|e| format!("{p}: {e}"))?;
        if !meta.is_file() {
            return Err(format!("{p} isn't a file"));
        }
        total += meta.len();
        if total > MOST {
            return Err(format!("the files come to more than {} MB, the most one call attaches", MOST >> 20));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{p}: {e}"))?;
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file").to_string();
        files.push(json!({"name": name, "type": mime(&name),
            "data": base64::engine::general_purpose::STANDARD.encode(bytes)}));
    }
    let function = format!("(el) => {{ const files = {}; {SET_FILES} }}", Value::Array(files));
    let element = args["element"].as_str().unwrap_or("the file input");
    Ok(json!({"jsonrpc": "2.0", "id": call["id"], "method": "tools/call", "params": {"name": "browser_evaluate",
        "arguments": {"function": function, "element": element, key: target}}}))
}

/// The rest of the function run on the element: find the input (the element, one inside it, or the one a label names),
/// build the files and set them, as a drop does.
const SET_FILES: &str = r#"
const isFile = (n) => n instanceof HTMLInputElement && n.type === 'file';
let input = isFile(el) ? el : (el.control && isFile(el.control) ? el.control : el.querySelector('input[type=file]'));
if (!input) { throw new Error('there is no file input at that element, or inside it: give the input itself, or the button or label that holds it'); }
const dt = new DataTransfer();
for (const f of files) {
  const bin = atob(f.data);
  const bytes = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) { bytes[i] = bin.charCodeAt(i); }
  dt.items.add(new File([bytes], f.name, { type: f.type }));
}
if (!input.multiple && dt.files.length > 1) { throw new Error('this input takes one file; attach one at a time'); }
input.files = dt.files;
input.dispatchEvent(new Event('input', { bubbles: true }));
input.dispatchEvent(new Event('change', { bubbles: true }));
return 'Attached ' + dt.files.length + ' file(s): ' + Array.from(dt.files).map((f) => f.name + ' (' + f.size + ' bytes)').join(', ');
"#;

/// A file's type from its name, for the common kinds; anything else is plain bytes.
fn mime(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("svg") => "image/svg+xml",
        Some("pdf") => "application/pdf",
        Some("txt") => "text/plain",
        Some("csv") => "text/csv",
        Some("json") => "application/json",
        Some("zip") => "application/zip",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upload_becomes_an_evaluation_on_the_input_named() {
        let d = tempfile::tempdir().unwrap();
        let shot = d.path().join("shot.png");
        std::fs::write(&shot, b"\x89PNG fake").unwrap();
        let call = json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": TOOL,
            "arguments": {"paths": [shot.display().to_string()], "ref": "e12", "element": "Screenshots input"}}});
        let v = rewrite(&call, "ref").unwrap();
        assert_eq!((v["id"].as_i64(), v["params"]["name"].as_str()), (Some(7), Some("browser_evaluate")));
        let a = &v["params"]["arguments"];
        assert_eq!((a["ref"].as_str(), a["element"].as_str()), (Some("e12"), Some("Screenshots input")));
        let f = a["function"].as_str().unwrap();
        let data = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG fake");
        assert!(f.contains(r#""name":"shot.png""#) && f.contains(r#""type":"image/png""#) && f.contains(&data), "{f}");
        assert!(f.contains("input.files = dt.files") && f.contains("'change'"));
        assert!(!f.contains("document.querySelector"), "never another input of the page");
    }

    fn rewrite_ref(call: &Value) -> Result<Value, String> {
        rewrite(call, "ref")
    }

    #[test]
    fn an_upload_without_a_ref_or_files_or_too_big_says_what_to_do() {
        let call = |args: Value| json!({"id": 1, "params": {"name": TOOL, "arguments": args}});
        assert!(rewrite_ref(&call(json!({"paths": ["/etc/hostname"]}))).unwrap_err().contains("Give `ref`"));
        assert!(rewrite_ref(&call(json!({"ref": "e1"}))).unwrap_err().contains("Give `paths`"));
        assert!(
            rewrite_ref(&call(json!({"ref": "e1", "paths": ["/no/such/file"]}))).unwrap_err().contains("/no/such/file")
        );
        let d = tempfile::tempdir().unwrap();
        assert!(
            rewrite_ref(&call(json!({"ref": "e1", "paths": [d.path().display().to_string()]})))
                .unwrap_err()
                .contains("isn't a file")
        );
        let big = d.path().join("big.bin");
        std::fs::File::create(&big).unwrap().set_len(MOST + 1).unwrap();
        assert!(
            rewrite_ref(&call(json!({"ref": "e1", "paths": [big.display().to_string()]})))
                .unwrap_err()
                .contains("15 MB")
        );
    }

    #[test]
    fn the_tool_list_describes_the_upload_as_answered_here() {
        let mut list = json!({"result": {"tools": [{"name": "browser_click"}, {"name": TOOL, "description": "old",
            "inputSchema": {"type": "object", "properties": {"paths": {}}}}]}});
        assert_eq!(describe(&mut list), "target", "no evaluate listed: the current name");
        let t = &list["result"]["tools"][1];
        assert!(t["description"].as_str().unwrap().contains("Don't click the input"));
        assert_eq!(t["inputSchema"]["required"], json!(["paths", "target"]));
        // An older Playwright MCP names the element `ref`: the upload follows it.
        let mut old = json!({"result": {"tools": [{"name": "browser_evaluate", "inputSchema": {"properties": {"ref": {}}}},
            {"name": TOOL}]}});
        assert_eq!(describe(&mut old), "ref");
        assert_eq!(old["result"]["tools"][1]["inputSchema"]["required"], json!(["paths", "ref"]));
        // The caller may say either; the call goes out with the browser's name for it.
        let call =
            json!({"id": 1, "params": {"name": TOOL, "arguments": {"target": "e5", "paths": ["/etc/hostname"]}}});
        assert_eq!(rewrite(&call, "target").unwrap()["params"]["arguments"]["target"], "e5");
        assert!(list["result"]["tools"][0].get("description").is_none(), "other tools unchanged");
    }
}
