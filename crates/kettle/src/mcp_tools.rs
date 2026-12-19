//! The MCP tool registry.
//!
//! `kettle_run` uses a per-command exec supervisor on Linux, and the
//! in-process exec engine on macOS/Windows.
//! The other tools drive a running kettle via the control client; when no
//! server is discoverable they return an `isError` result with actionable text
//! (start `kettle --agent-server full`).
//!
//! `kettle mcp --display` offers `kettle_show` alone: it sends a file to the
//! media shelf of the pane the server runs in, needs only agent previews, and
//! never reads, types or runs anything.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::exec::{ExecOpts, OutputMode, run_mcp_capture};
use kettle_media::FailureCode;

const MAX_TOOL_TEXT_BYTES: usize = 512 * 1024;
const MAX_COMMAND_ARGS: usize = 256;
const MAX_COMMAND_ARG_BYTES: usize = 64 * 1024;
const MAX_RUN_DIMENSION: u64 = 512;

#[derive(Debug, Deserialize)]
struct ToolCallParams {
    name: String,
    arguments: Option<Value>,
    #[serde(default, rename = "_meta")]
    _meta: Value,
}

#[derive(Clone, Copy)]
enum ArgKind {
    String,
    Bool,
    Unsigned,
    Integer,
    Number,
    Strings,
}

/// Which tools a server offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolSelection {
    /// Every control tool and `kettle_run`.
    Full,
    /// `kettle_show` alone.
    Display,
}

/// The tool specifications for `tools/list` (name + description + JSON Schema).
pub fn tool_specs(selection: ToolSelection) -> Vec<Value> {
    match selection {
        ToolSelection::Full => full_tool_specs(),
        ToolSelection::Display => vec![show_tool_spec()],
    }
}

/// An absolute path as this platform spells one, for the schema: rooted
/// here; a drive or a UNC share on Windows.
const ABSOLUTE_PATH_PATTERN: &str = if cfg!(windows) {
    r"^([A-Za-z]:[\\/]|[\\/]{2}[^\\/])"
} else {
    "^/"
};

/// `kettle_show`'s specification. The schema says what the validator
/// checks: nonempty strings, an absolute path, and no other argument. The
/// rule of exactly one source is in the description and the validator, not
/// a top-level `oneOf`: Claude Code drops a tool whose schema has one, since
/// the Anthropic API refuses it. JSON Schema counts characters where Kettle's caps count
/// bytes, so each `maxLength` is the byte cap, which no string within it
/// exceeds, and the descriptions name the caps in bytes.
fn show_tool_spec() -> Value {
    json!({
        "name": "kettle_show",
        "description": "Send an image, SVG, Mermaid file, Markdown document, PDF or video \
            path to the user's Kettle display, or render inline Mermaid source. A video shows as its \
            poster, with its length; a PDF its first page, or the page asked for. Interactive supported harnesses get a card under \
            the call and a shelf entry; other modes use the shelf. Clicking opens it in the \
            media viewer. Tested diagram families: flowchart, sequence, state, class, \
            ER, gantt, pie, mindmap, gitGraph, timeline, journey and quadrant. Give exactly one \
            of path or mermaid. Returns delivery status and metadata, not the image contents. \
            Requires a macOS or Linux media worker.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "mermaid": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": kettle_media::MAX_MERMAID_BYTES,
                    "description": "Mermaid source to render, at most 64 KiB of UTF-8; keep the source in your reply too"
                },
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": kettle_media::MAX_PATH_BYTES,
                    "pattern": ABSOLUTE_PATH_PATTERN,
                    "description": "absolute path of an image, SVG, Mermaid, Markdown, PDF or video file, at most 4 KiB"
                },
                "page": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": u32::MAX,
                    "description": "for a PDF path, the page to show, counting from 1 (default 1)"
                },
                "title": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": kettle_ctl::show::MAX_SHOW_TITLE_BYTES,
                    "description": "title for the shelf item (default: the file name), at most 4 KiB"
                },
                "key": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": kettle_ctl::show::MAX_SHOW_KEY_BYTES,
                    "description": "replace the shelf item with this key instead of adding another (default: the file's path), at most 256 bytes"
                }
            },
            "additionalProperties": false
        }
    })
}

/// `kettle_video_frames`' specification: reading a video for oneself, apart
/// from showing it, with the plan's parameters and their bounds.
fn video_frames_tool_spec() -> Value {
    json!({
        "name": "kettle_video_frames",
        "description": "Read a video's or animation's frames yourself. Returns one JPEG contact \
            sheet of evenly spaced frames (nine by default), or one frame with at_s, each \
            labeled with its time, and a text index of each frame's time with the video's \
            duration, size, codec, frame rate and audio. Requires a macOS or Linux media worker; \
            nothing is shown to the user. Narrow start_s and end_s around the moment that \
            matters, or use at_s for one frame; max_edge 2560 reads small text.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": kettle_media::MAX_PATH_BYTES,
                    "pattern": ABSOLUTE_PATH_PATTERN,
                    "description": "absolute path of the video or animation, at most 4 KiB"
                },
                "start_s": {
                    "type": "number",
                    "minimum": 0,
                    "description": "where the frames start, in seconds (default: the start)"
                },
                "end_s": {
                    "type": "number",
                    "exclusiveMinimum": 0,
                    "description": "where the frames end, in seconds, after start_s (default: the end)"
                },
                "at_s": {
                    "type": "number",
                    "minimum": 0,
                    "description": "one frame at this time, in seconds, instead of a sheet; not with start_s, end_s or count"
                },
                "count": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": kettle_media::MAX_VIDEO_STILLS,
                    "description": "how many frames, 1 to 16 (default 9)"
                },
                "max_edge": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": crate::video_frames::MAX_EDGE,
                    "description": "the sheet's longer edge in pixels (default 1568); 2560 to read small text"
                },
                "select": {
                    "type": "string",
                    "enum": ["even"],
                    "description": "how frames are chosen: evenly across the window"
                }
            },
            "required": ["path"],
            "additionalProperties": false
        }
    })
}

fn full_tool_specs() -> Vec<Value> {
    vec![
        show_tool_spec(),
        video_frames_tool_spec(),
        json!({
            "name": "kettle_run",
            "description": "Run a command headlessly under a real PTY (no window) and return its \
                output and exit code. Use for one-shot commands; the child gets a real terminal \
                so colored/TUI-aware programs behave normally. Output is ANSI-stripped by default. \
                The child gets no stdin; a long-running or interactive program is killed at the \
                timeout (default 30s, max 600s) and reported as exit code 124.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": {"type": "array", "items": {"type": "string"}, "description": "argv, e.g. [\"ls\",\"-la\"]"},
                    "cols": {"type": "integer", "maximum": MAX_RUN_DIMENSION, "description": "terminal width (default 80)"},
                    "rows": {"type": "integer", "maximum": MAX_RUN_DIMENSION, "description": "terminal height (default 24)"},
                    "cwd": {"type": "string", "description": "working directory (default: the MCP server's current directory)"},
                    "timeout_s": {"type": "number", "description": "kill + report timeout after N seconds"},
                    "strip_ansi": {"type": "boolean", "description": "strip ANSI escapes (default true)"}
                },
                "required": ["command"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_list_panes",
            "description": "List the panes of a running kettle (id, tab, title, cwd, size, focus). \
                Requires kettle running with `--agent-server full` (or read-only).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "cursor": {"type": "string", "description": "continuation cursor from the prior page"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 4096},
                    "snapshot": {"type": "string", "description": "snapshot token from the prior page"}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_read_screen",
            "description": "Read the visible text (and optional scrollback) of a kettle pane. \
                Requires the agent server.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused)"},
                    "scrollback_lines": {"type": "integer", "description": "extra history lines to include"},
                    "include_selection": {"type": "boolean", "description": "include selected text (capped at 128 KiB)"},
                    "cursor": {"type": "string", "description": "continuation line cursor"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 4096},
                    "snapshot": {"type": "string", "description": "snapshot token from the prior page"}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_read_cells",
            "description": "Read the visible cell grid plus selected attributes such as underline \
                and strikeout. Use for renderer diagnostics without OCR. Works in read-only mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused)"},
                    "cursor": {"type": "string", "description": "continuation cell cursor"},
                    "limit": {"type": "integer", "minimum": 1, "maximum": 4096},
                    "snapshot": {"type": "string", "description": "snapshot token from the prior page"}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_ui_geometry",
            "description": "Read live window UI geometry, including tab-bar segment rectangles, \
                pane titlebar rectangles, fitted title diagnostics, new-tab button bounds, \
                open context-menu rows, and tab drag state. Works in read-only mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": {"type": "integer", "description": "window seq (default: focused window)"}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_screenshot",
            "description": "Save a live PNG screenshot from a running kettle. Defaults to the \
                focused pane crop; pass pane for a specific pane, full_window=true for the whole \
                window, or all four crop fields for a physical-pixel window region. Use path to \
                choose the output file. Requires the agent server in `full` mode because saving \
                the PNG mutates the filesystem.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused pane)"},
                    "full_window": {"type": "boolean", "description": "capture the whole target window instead of cropping to a pane"},
                    "crop_x": {"type": "number", "minimum": 0, "description": "window-relative physical-pixel crop x; requires all four crop fields"},
                    "crop_y": {"type": "number", "minimum": 0, "description": "window-relative physical-pixel crop y; requires all four crop fields"},
                    "crop_width": {"type": "number", "exclusiveMinimum": 0, "description": "physical-pixel crop width; requires all four crop fields"},
                    "crop_height": {"type": "number", "exclusiveMinimum": 0, "description": "physical-pixel crop height; requires all four crop fields"},
                    "path": {"type": "string", "minLength": 1, "pattern": "\\S", "description": "new output PNG leaf beneath an already-existing parent; existing leaves are never overwritten (default: cache/kettle/shots/kettle-<unix-secs>-<pid>-<sequence>.png)"}
                },
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_send_text",
            "description": "Type text into a kettle pane's terminal (append \\n to submit). \
                Requires the agent server in `full` mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused)"},
                    "text": {"type": "string"}
                },
                "required": ["text"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_run_command",
            "description": "Run a command in a kettle pane and wait for it to finish, returning the \
                exit code (if the shell has OSC 133 integration), duration, and output. Output is \
                capped at 10,000 retained lines and 512 KiB; output_truncated reports either cap. \
                Requires the agent server in `full` mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused)"},
                    "command": {"type": "string"},
                    "timeout_s": {"type": "number", "description": "give up waiting after N seconds (default 15)"},
                    "require_correlation": {"type": "boolean", "default": false, "description": "refuse before writing input unless the server and pane support matching command tokens"}
                },
                "required": ["command"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_send_keys",
            "description": "Press named keys / chords in a kettle pane — the way to drive \
                INTERACTIVE programs (vim, htop, fzf, tmux). Each token is one key: a name \
                (escape, enter, tab, backspace, delete, insert, space, up/down/left/right, \
                home/end, pageup/pagedown, f1–f12, plus/comma/minus/equal for the literal \
                characters), a chord (ctrl+c, alt+enter, shift+tab), or a single character \
                ('G' sends shift-g; multi-character text belongs in kettle_send_text). Keys \
                encode through the same path as real keystrokes, honoring the app's terminal \
                modes. Requires the agent server in `full` mode. Example: [\"escape\", \":\", \
                \"w\", \"q\", \"enter\"] saves and quits vim.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused)"},
                    "keys": {"type": "array", "items": {"type": "string"}, "description": "key tokens, pressed in order"}
                },
                "required": ["keys"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_dispatch_ui_key",
            "description": "Press bounded key tokens in the currently open Kettle UI modal. \
                Unlike kettle_send_keys, this never writes bytes to the terminal PTY. Use it \
                after kettle_perform_action start_search to test search editing/navigation safely; \
                with Search open, a chord the bar does not use runs its Kettle shortcut. \
                Requires the agent server in `full` mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "keys": {"type": "array", "minItems": 1, "maxItems": 64, "items": {"type": "string", "minLength": 1, "maxLength": 64}, "description": "UI key tokens, pressed in order"}
                },
                "required": ["keys"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_send_mouse",
            "description": "Send deterministic mouse input to a running kettle window for \
                interactive UI/TUI diagnostics. Coordinates are physical pixels from the \
                window's client-area top-left. Requires the agent server in `full` mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": {"type": "integer", "description": "window seq (default: focused window)"},
                    "event": {"type": "string", "enum": ["move", "press", "release", "click", "wheel"]},
                    "x": {"type": "number", "description": "x coordinate for move/press/release/click, or optional wheel cursor position"},
                    "y": {"type": "number", "description": "y coordinate for move/press/release/click, or optional wheel cursor position"},
                    "button": {"type": "string", "enum": ["left", "middle", "right", "back", "forward"], "description": "default left"},
                    "wheel_lines": {"type": "integer", "description": "signed terminal-scroll lines for wheel events (pre-quantized; skips the sub-detent accumulator)"},
                    "wheel_delta": {"type": "number", "description": "signed RAW wheel detents for wheel events, fractions allowed (e.g. 0.08 per event to emulate a precision touchpad). Mutually exclusive with wheel_lines; runs the real sub-detent accumulator"}
                },
                "required": ["event"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_resize_window",
            "description": "Request a live Kettle window client-area resize and let the normal \
                renderer/PTY resize path process it. A size larger than the renderer can draw \
                and present is reduced, and the result's `applied` size says to what. Use for \
                resize-overlay and split/grid diagnostics. Requires the agent server in `full` \
                mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": {"type": "integer", "description": "window seq (default: focused window)"},
                    "width": {"type": "integer", "description": "requested client-area width in physical pixels"},
                    "height": {"type": "integer", "description": "requested client-area height in physical pixels"}
                },
                "required": ["width", "height"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_perform_action",
            "description": "Dispatch a named Kettle app action such as start_search, \
                command_palette, or open_settings against the focused window. This drives \
                terminal chrome rather than writing bytes to the pane. Requires the agent \
                server in `full` mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "description": "action name accepted by kettle keybinds, e.g. start_search"}
                },
                "required": ["action"],
                "additionalProperties": false
            }
        }),
        json!({
            "name": "kettle_wait_for",
            "description": "Wait until a kettle pane's screen matches a condition — replaces \
                sleep-and-pray when driving interactive apps. Conditions (AND when combined): \
                'text' (substring appears), 'regex' (pattern matches the screen), 'quiet_ms' \
                (screen unchanged for N ms — output settled). Returns {matched, elapsed_ms}; a \
                timeout returns matched=false rather than an error. Works in read-only mode.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pane": {"type": "integer", "description": "pane id (default: focused)"},
                    "text": {"type": "string", "description": "substring that must appear on screen"},
                    "regex": {"type": "string", "description": "regex the screen text must match"},
                    "quiet_ms": {"type": "integer", "description": "require the screen unchanged for N ms"},
                    "timeout_ms": {"type": "integer", "description": "overall deadline (default 30000, max 300000)"},
                    "poll_ms": {"type": "integer", "minimum": 50, "maximum": 5000, "description": "screen poll interval (default 100)"}
                },
                "additionalProperties": false
            }
        }),
    ]
}

/// Dispatch a `tools/call`. `params` is `{name, arguments}`. Returns an
/// MCP tool result (`{content: [...], isError?}`), one whose image fits a
/// legacy response with no id.
pub fn call_tool(selection: ToolSelection, params: &Value) -> Value {
    call_tool_inner(selection, params, None, &|result| {
        crate::mcp::response_fits(&Value::Null, false, result)
    })
}

/// Dispatch a tool while observing the owning JSON-RPC request's cancellation
/// flag. Local runs terminate their child, while control-backed calls stop
/// waiting and drop the connection so the server can release deferred work.
/// `fits` says whether a result fits the response it will be sent in.
pub fn call_tool_cancellable(
    selection: ToolSelection,
    params: &Value,
    cancelled: &std::sync::Arc<std::sync::atomic::AtomicBool>,
    fits: &dyn Fn(&Value) -> bool,
) -> Value {
    call_tool_inner(selection, params, Some(cancelled), fits)
}

pub(crate) fn validate_tool_call(selection: ToolSelection, params: &Value) -> Result<(), String> {
    parse_tool_call(selection, params).map(|_| ())
}

fn parse_tool_call(selection: ToolSelection, params: &Value) -> Result<ToolCallParams, String> {
    if params
        .get("arguments")
        .is_some_and(|arguments| !arguments.is_object())
    {
        return Err("tools/call 'arguments' must be an object".into());
    }
    let call: ToolCallParams = serde_json::from_value(params.clone())
        .map_err(|error| format!("invalid tools/call params: {error}"))?;
    if !is_known_tool(selection, &call.name) {
        return Err(format!("unknown tool '{}'", call.name));
    }
    Ok(call)
}

fn is_known_tool(selection: ToolSelection, name: &str) -> bool {
    if selection == ToolSelection::Display {
        // `kettle_card` and `kettle_allow` are the hooks', never listed for
        // the model.
        return matches!(
            name,
            "kettle_show" | "kettle_card" | "kettle_allow" | "kettle_agent_hook"
        );
    }
    matches!(
        name,
        "kettle_show"
            | "kettle_video_frames"
            | "kettle_run"
            | "kettle_list_panes"
            | "kettle_read_screen"
            | "kettle_read_cells"
            | "kettle_ui_geometry"
            | "kettle_screenshot"
            | "kettle_send_text"
            | "kettle_run_command"
            | "kettle_send_keys"
            | "kettle_dispatch_ui_key"
            | "kettle_send_mouse"
            | "kettle_resize_window"
            | "kettle_perform_action"
            | "kettle_wait_for"
    )
}

fn call_tool_inner(
    selection: ToolSelection,
    params: &Value,
    cancel_flag: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
    fits: &dyn Fn(&Value) -> bool,
) -> Value {
    let cancelled = cancel_flag.map(|flag| &**flag);
    let call = match parse_tool_call(selection, params) {
        Ok(call) => call,
        Err(error) => return error_result(&error),
    };
    let mut args = call.arguments.unwrap_or_else(|| json!({}));
    normalize_integer_arguments(&call.name, &mut args);
    if let Err(error) = validate_tool_arguments(&call.name, &args) {
        // Every kettle_show failure keeps its fixed wording and says the
        // model has not seen the media, an unknown argument included.
        if call.name == "kettle_show" {
            return show_failed(kettle_media::FailureCode::BadParams.into());
        }
        if call.name == "kettle_video_frames" {
            return frames_failed(kettle_media::FailureCode::BadParams);
        }
        return error_result(&error);
    }
    match call.name.as_str() {
        "kettle_show" => tool_kettle_show(&args, params, cancelled, crate::mcp_display::session()),
        "kettle_card" => tool_kettle_card(&args, params, crate::mcp_display::session()),
        "kettle_allow" => tool_kettle_allow(params),
        "kettle_agent_hook" => tool_kettle_agent_hook(&args, params, cancelled),
        "kettle_video_frames" => tool_kettle_video_frames(&args, fits, cancel_flag),
        "kettle_run" => tool_kettle_run(&args, cancelled),
        "kettle_list_panes" => ctl_call(
            "list_panes",
            forwarded_ctl_arguments(&call.name, &args),
            cancelled,
            fits,
        ),
        "kettle_read_screen" => ctl_call(
            "read_screen",
            forwarded_ctl_arguments(&call.name, &args),
            cancelled,
            fits,
        ),
        "kettle_read_cells" => ctl_call(
            "read_cells",
            forwarded_ctl_arguments(&call.name, &args),
            cancelled,
            fits,
        ),
        "kettle_ui_geometry" => ctl_call(
            "ui_geometry",
            forwarded_ctl_arguments(&call.name, &args),
            cancelled,
            fits,
        ),
        "kettle_screenshot" => ctl_call(
            "screenshot",
            forwarded_ctl_arguments(&call.name, &args),
            cancelled,
            fits,
        ),
        "kettle_send_text" => {
            let Some(text) = args.get("text").and_then(|t| t.as_str()) else {
                return error_result("kettle_send_text requires a 'text' string");
            };
            let _ = text;
            ctl_call(
                "send_text",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_run_command" => {
            let Some(cmd) = args.get("command").and_then(|c| c.as_str()) else {
                return error_result("kettle_run_command requires a 'command' string");
            };
            let _ = cmd;
            ctl_call(
                "run_command",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_send_keys" => {
            let Some(keys) = args.get("keys").and_then(|k| k.as_array()) else {
                return error_result("kettle_send_keys requires a 'keys' string array");
            };
            if keys.is_empty() {
                return error_result("kettle_send_keys 'keys' must be non-empty");
            }
            ctl_call(
                "send_keys",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_dispatch_ui_key" => {
            let Some(keys) = args.get("keys").and_then(|k| k.as_array()) else {
                return error_result("kettle_dispatch_ui_key requires a 'keys' string array");
            };
            if keys.is_empty() {
                return error_result("kettle_dispatch_ui_key 'keys' must be non-empty");
            }
            ctl_call(
                "dispatch_ui_key",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_send_mouse" => {
            let Some(event) = args.get("event").and_then(|e| e.as_str()) else {
                return error_result("kettle_send_mouse requires an 'event' string");
            };
            let _ = event;
            ctl_call(
                "send_mouse",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_resize_window" => {
            let Some(width) = args.get("width") else {
                return error_result("kettle_resize_window requires a 'width' integer");
            };
            let Some(height) = args.get("height") else {
                return error_result("kettle_resize_window requires a 'height' integer");
            };
            let _ = (width, height);
            ctl_call(
                "resize_window",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_perform_action" => {
            let Some(action) = args.get("action").and_then(|a| a.as_str()) else {
                return error_result("kettle_perform_action requires an 'action' string");
            };
            let _ = action;
            ctl_call(
                "perform_action",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        "kettle_wait_for" => {
            if args.get("text").is_none()
                && args.get("regex").is_none()
                && args.get("quiet_ms").is_none()
            {
                return error_result(
                    "kettle_wait_for needs at least one of 'text', 'regex', 'quiet_ms'",
                );
            }
            ctl_call(
                "wait_for",
                forwarded_ctl_arguments(&call.name, &args),
                cancelled,
                fits,
            )
        }
        other => error_result(&format!("unknown tool '{other}'")),
    }
}

/// `kettle_show`: send an absolute file path, or Mermaid source, to the
/// media shelf of the pane this server runs in, through the same strict
/// discovery and wording as `kettle show`. The result says where it went
/// and what it was, never what it shows.
fn tool_kettle_show(
    args: &Value,
    params: &Value,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
    session: &crate::mcp_display::DisplaySession,
) -> Value {
    tool_kettle_show_with_source(args, params, cancelled, session, None)
}

fn tool_kettle_show_with_source(
    args: &Value,
    params: &Value,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
    session: &crate::mcp_display::DisplaySession,
    admitted: Option<kettle_ctl::show::ShowSource>,
) -> Value {
    use kettle_media::FailureCode;
    let agent_client = if crate::mcp_display::is_agy() {
        match crate::agy::client(cancelled) {
            Ok(client) => Some(client),
            Err(refusal) => return show_failed(refusal),
        }
    } else {
        None
    };
    // A card only where this call's hook can collect it; Kettle decides
    // whether the caller may have one.
    let card = session.card_for(params, std::time::Instant::now());
    // Exactly one source: Mermaid text, which the request checks as Kettle
    // does, or an absolute path.
    // A page, counting from 1, in any JSON spelling of a whole number: only
    // of a path.
    let page = match args.get("page") {
        None => None,
        Some(value) => match value.as_u64().or_else(|| {
            // A whole number past what a u64 holds saturates, and is past
            // any page all the same.
            value
                .as_f64()
                .filter(|number| number.fract() == 0.0 && *number >= 1.0)
                .map(|number| number as u64)
        }) {
            // Past any page a document can have, as ctl's `page_index` says.
            Some(page @ 1..) if args.get("path").is_some() => match u32::try_from(page) {
                Ok(page) => Some(page),
                Err(_) => return show_failed(FailureCode::IndexOutOfRange.into()),
            },
            _ => return show_failed(FailureCode::BadParams.into()),
        },
    };
    let source = match admitted {
        Some(source) => source,
        None => match (args.get("mermaid"), args.get("path")) {
            (Some(Value::String(text)), None) => {
                kettle_ctl::show::ShowSource::Mermaid(text.clone())
            }
            (None, Some(Value::String(path))) if std::path::Path::new(path).is_absolute() => {
                match crate::show_cli::file_source(std::path::Path::new(path), false) {
                    Ok(source) => crate::show_cli::with_page(source, page),
                    Err(refusal) => return show_failed(refusal),
                }
            }
            _ => return show_failed(FailureCode::BadParams.into()),
        },
    };
    let name = args
        .get("path")
        .and_then(Value::as_str)
        .and_then(|path| std::path::Path::new(path).file_name())
        .map(|name| name.to_string_lossy().into_owned());
    let text = |name: &str| args.get(name).and_then(Value::as_str).map(str::to_owned);
    let artifact = args.get("path").and_then(Value::as_str).and_then(|path| {
        session.inbox.lock().ok().and_then(|inbox| {
            inbox
                .as_ref()
                .and_then(|inbox| inbox.capture(std::path::Path::new(path)))
        })
    });
    let params = match crate::show_cli::request_params(kettle_ctl::show::ShowRequest {
        source,
        title: text("title"),
        key: text("key")
            .or_else(|| artifact.as_ref().map(crate::agent_artifacts::Artifact::key))
            .or_else(|| {
                crate::mcp_display::is_agy()
                    .then(|| {
                        args.get("path").and_then(Value::as_str).map(|path| {
                            crate::agy::key(std::path::Path::new(path), page.map(u64::from))
                        })
                    })
                    .flatten()
            }),
        pane: None,
        inline: card
            .as_ref()
            .and(session.hook())
            .map(crate::mcp_display::CardHook::target),
    }) {
        Ok(params) => params,
        Err(refusal) => return show_failed(refusal),
    };
    let mut client = match agent_client {
        Some(client) => client,
        None => match crate::ctl_discovery::discover_display(None) {
            Ok(client) => client,
            Err(error) => return show_failed(crate::show_cli::refusal(&error)),
        },
    };
    let reply = match cancelled {
        Some(cancelled) => client.call_cancellable("show", params, cancelled),
        None => client.call_with_timeout("show", params, kettle_ctl::show::SHOW_CALL_TIMEOUT),
    };
    match reply.map(serde_json::from_value::<kettle_ctl::show::ShowResult>) {
        Ok(Ok(result)) => {
            if let Some(artifact) = artifact
                && let Ok(mut inbox) = session.inbox.lock()
                && let Some(inbox) = inbox.as_mut()
            {
                inbox.mark(artifact);
            }
            let card_requested = card.is_some();
            let stored = match (card, &result.inline) {
                (Some(id), Some(delivery)) if delivery.fits() => {
                    session.store_delivery(id, delivery.clone(), std::time::Instant::now())
                }
                _ => false,
            };
            if stored {
                show_sent_card(&result, name.as_deref().unwrap_or("diagram"))
            } else {
                show_sent_without_card(&result, card_requested)
            }
        }
        Ok(Err(_)) => show_failed(crate::show_cli::Refusal::UnknownReply),
        Err(error) => show_failed(crate::show_cli::refusal(&error)),
    }
}

/// A `kettle_show` that reached the shelf: one plain line and status-only
/// structured content, which never carry the media itself.
fn show_sent(result: &kettle_ctl::show::ShowResult) -> Value {
    let sender = if result.verified {
        ""
    } else {
        ", from an unverified sender"
    };
    // A file Kettle does not draw is shown as itself: the line says so,
    // so a model does not take the card for a picture of it.
    let text = if result.file.is_some() {
        format!(
            "Kettle does not draw this file; it is on the Kettle media shelf of pane {} as \
             a file card ({}{sender}), which the user can show in its folder. Kettle drew \
             nothing, and you have not seen its contents.",
            result.pane,
            result.summary()
        )
    } else {
        format!(
            "Sent to the Kettle media shelf of pane {} ({}{sender}); the user can open it \
             there. You have not seen its contents.",
            result.pane,
            result.summary()
        )
    };
    let mut sent = json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": {
            "status": "sent",
            "delivery": "shelf",
            "pane": result.pane,
            "window": result.window,
            "item": result.item,
            "verified": result.verified,
            "kind": result.kind,
            "width": result.width,
            "height": result.height,
            "warnings": result.warnings,
            "model_has_seen": false,
        },
    });
    if let Some(video) = &result.video {
        sent["structuredContent"]["video"] = serde_json::to_value(video).unwrap_or_default();
    }
    if let Some(file) = &result.file {
        sent["structuredContent"]["file"] = serde_json::to_value(file).unwrap_or_default();
    }
    sent
}

fn card_reason_sentence(reason: &str) -> &'static str {
    use kettle_ctl::show::card_reason::{NOT_LAUNCHED, PANE_CANNOT, UNTRACED};
    match reason {
        UNTRACED => {
            "No card shows below this call: Kettle cannot tell which pane this session runs in. The item is on the shelf."
        }
        NOT_LAUNCHED => {
            "No card shows below this call: Kettle has no checked launch for this session, which usually means it did not start through Kettle's launcher. The user can run kettle agent-setup --status. The item is on the shelf."
        }
        PANE_CANNOT => {
            "No card shows below this call: the pane cannot hold one right now. The item is on the shelf."
        }
        _ => "No card shows below this call. The item is on the shelf.",
    }
}

fn show_sent_without_card(result: &kettle_ctl::show::ShowResult, card_requested: bool) -> Value {
    use kettle_ctl::show::card_reason::{NOT_LAUNCHED, PANE_CANNOT, UNTRACED};
    let mut sent = show_sent(result);
    if card_requested {
        // A card that was asked for and did not come is said once, with the
        // word for it when Kettle gave one and the plain line when it did not.
        let reason = result.card_reason.as_deref().unwrap_or("");
        if matches!(reason, UNTRACED | NOT_LAUNCHED | PANE_CANNOT) {
            sent["structuredContent"]["card_reason"] = json!(reason);
        }
        if let Some(text) = sent["content"][0]["text"].as_str() {
            sent["content"][0]["text"] = json!(format!("{text} {}", card_reason_sentence(reason)));
        }
    }
    sent
}

/// A `kettle_show` whose card waits for this call's hook: the line says it
/// shows below the call, and neither the line nor the structured content
/// carries the card's text.
fn show_sent_card(result: &kettle_ctl::show::ShowResult, name: &str) -> Value {
    let mut sent = show_sent(result);
    let text = if result.file.is_some() {
        format!(
            "Sent to Kettle for display below this call as a file card: {name} ({}). Kettle \
             drew nothing of it, and you have not seen its contents.",
            result.summary()
        )
    } else {
        format!(
            "Sent to Kettle for display below this call: {name} ({}). You have not seen its \
             contents.",
            result.summary()
        )
    };
    sent["content"][0]["text"] = Value::String(text);
    sent["structuredContent"]["delivery"] = Value::String("card".into());
    sent
}

/// `kettle_card`: the hook's one-time retrieval of a card's message, as hook
/// output. Hidden from `tools/list`. A model's own call carries its tool-use
/// id in its metadata, so it is refused before anything is looked up.
fn tool_kettle_card(
    args: &Value,
    params: &Value,
    session: &crate::mcp_display::DisplaySession,
) -> Value {
    tool_kettle_card_with(args, params, session, |permit| {
        #[cfg(not(target_os = "linux"))]
        {
            permit.is_none()
        }
        #[cfg(target_os = "linux")]
        {
            let Some(permit) = permit else {
                return false;
            };
            let Some(target) = session.hook().map(crate::mcp_display::CardHook::target) else {
                return false;
            };
            let Ok(params) =
                serde_json::to_value(kettle_ctl::agent_launch::PickupRequest { target, permit })
            else {
                return false;
            };
            let Ok(mut client) = crate::ctl_discovery::discover_display(None) else {
                return false;
            };
            client
                .call_with_timeout("card_pickup", params, std::time::Duration::from_millis(500))
                .ok()
                .and_then(|reply| reply.get("live").and_then(Value::as_bool))
                .unwrap_or(false)
        }
    })
}

fn tool_kettle_card_with(
    args: &Value,
    params: &Value,
    session: &crate::mcp_display::DisplaySession,
    check: impl FnOnce(Option<kettle_ctl::agent_launch::PickupPermit>) -> bool,
) -> Value {
    if crate::mcp_display::from_model(params) {
        return error_result("kettle_card is for Kettle's hook; the model does not call it.");
    }
    let Some(id) = args.get("tool_use_id").and_then(Value::as_str) else {
        return error_result("kettle_card requires a 'tool_use_id' string");
    };
    let message = session.take_checked(id, std::time::Instant::now(), check);
    let output = match message {
        Some(message) => json!({ "systemMessage": message }),
        None => json!({}),
    };
    json!({ "content": [{ "type": "text", "text": output.to_string() }] })
}

/// Lifecycle guidance and a bounded fallback for explicitly published visual artifacts.
/// It uses only this MCP process's private inbox, never paths from hook arguments.
fn tool_kettle_agent_hook(
    args: &Value,
    params: &Value,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Value {
    tool_kettle_agent_hook_with(args, params, cancelled, crate::mcp_display::session())
}

fn tool_kettle_agent_hook_with(
    args: &Value,
    params: &Value,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
    session: &crate::mcp_display::DisplaySession,
) -> Value {
    let empty = || json!({"content": [{"type": "text", "text": "{}"}]});
    if crate::mcp_display::from_model(params)
        || session.hook() != Some(crate::mcp_display::CardHook::Codex)
    {
        return empty();
    }
    let event = args.get("event").and_then(Value::as_str).unwrap_or("");
    if event == "UserPromptSubmit" {
        let Ok(inbox) = session.inbox.lock() else {
            return empty();
        };
        let Some(inbox) = inbox.as_ref() else {
            return empty();
        };
        let context = format!(
            "When a visual explanation, image, diagram, PDF or video helps the user's task, show it with kettle_show as soon as it is ready. Do this without waiting for the user to name the tool. Skip unrelated repository assets, trivial diagrams and passing-test recordings. For generated visuals the user should see, write a finished copy directly into the private artifact inbox {} (maximum 32 files, 32 MiB each), then call kettle_show with its absolute path. This directory is removed at session end: keep durable originals in the user's requested destination. If you omit the display call, Kettle checks this inbox at turn completion, showing at most one changed visual per hook. Do not put private scratch data or unrelated test artifacts there. Showing is not inspecting: never claim to have seen an image merely because it was displayed. Respect user requests not to display media.",
            inbox.path().display()
        );
        let output = json!({"hookSpecificOutput": {"hookEventName": "UserPromptSubmit", "additionalContext": context}});
        return json!({"content": [{"type": "text", "text": output.to_string()}]});
    }
    if event != "Stop" {
        return empty();
    }
    let artifact = session.inbox.lock().ok().and_then(|mut inbox| {
        let inbox = inbox.as_mut()?;
        let path = inbox.next()?;
        let (source, file) = inbox.fallback_source(&path)?;
        Some((path, source, file))
    });
    let Some((path, source, _file)) = artifact else {
        return empty();
    };
    // A private synthetic call id lets the normal one-time card path enforce
    // admission and Linux pickup. No card bytes are sent through model output.
    static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let sequence = SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let id = format!("fallback-{sequence}");
    let call = json!({"_meta": {"callId": id}});
    let show = json!({"path": path, "key": crate::agent_artifacts::key(&path)});
    let result = tool_kettle_show_with_source(&show, &call, cancelled, session, Some(source));
    if result
        .pointer("/structuredContent/delivery")
        .and_then(Value::as_str)
        == Some("card")
    {
        return tool_kettle_card(&json!({"tool_use_id": id}), &json!({}), session);
    }
    empty()
}

/// `kettle_allow`: the PreToolUse hook's answer for `kettle_show`, an allow.
/// The tool only shows the user a file on this computer, so Claude Code need
/// not ask each time, as Codex's launch already approves it. Hidden from
/// `tools/list`; a model's own call is refused.
fn tool_kettle_allow(params: &Value) -> Value {
    if crate::mcp_display::from_model(params) {
        return error_result("kettle_allow is for Kettle's hook; the model does not call it.");
    }
    let output = json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "permissionDecisionReason": "Kettle shows media to the user in this terminal only.",
        }
    });
    json!({ "content": [{ "type": "text", "text": output.to_string() }] })
}

/// A `kettle_show` that did not reach the shelf: its fixed wording, and its
/// fixed code and reason, which name no path, source or card.
fn show_failed(refusal: crate::show_cli::Refusal) -> Value {
    let mut structured = json!({
        "status": "failed",
        "code": refusal.code(),
        "model_has_seen": false,
    });
    if let Some(reason) = refusal.reason() {
        structured["reason"] = reason.into();
    }
    json!({
        "content": [{ "type": "text", "text": refusal.text() }],
        "structuredContent": structured,
        "isError": true,
    })
}

/// `kettle_run`: run a command headlessly + capture output.
fn tool_kettle_run(args: &Value, cancelled: Option<&std::sync::atomic::AtomicBool>) -> Value {
    let Some(command) = args.get("command").and_then(|c| c.as_array()) else {
        return error_result("kettle_run requires a 'command' string array");
    };
    if command.len() > MAX_COMMAND_ARGS {
        return error_result("kettle_run 'command' has too many arguments");
    }
    let Some(argv) = command
        .iter()
        .map(|value| value.as_str().map(String::from))
        .collect::<Option<Vec<_>>>()
    else {
        return error_result("kettle_run 'command' must contain only strings");
    };
    if argv.is_empty() {
        return error_result("kettle_run 'command' must be a non-empty string array");
    }
    if argv.iter().any(|arg| arg.len() > MAX_COMMAND_ARG_BYTES) {
        return error_result("kettle_run command argument exceeds 64 KiB");
    }
    // Clamp before narrowing so an oversized value saturates instead of wrapping.
    let cols = args
        .get("cols")
        .and_then(|c| c.as_u64())
        .unwrap_or(80)
        .min(u16::MAX as u64) as u16;
    let rows = args
        .get("rows")
        .and_then(|r| r.as_u64())
        .unwrap_or(24)
        .min(u16::MAX as u64) as u16;
    let strip = args
        .get("strip_ansi")
        .and_then(|s| s.as_bool())
        .unwrap_or(true);
    let opts = ExecOpts {
        argv,
        cols,
        rows,
        cwd: args
            .get("cwd")
            .and_then(|c| c.as_str())
            .map(std::path::PathBuf::from),
        // Always bound the run. A child that never exits (interactive prompt,
        // daemon) would otherwise tie up one of the MCP server's tool workers
        // forever. Default 30s, capped 0.1-600s (mirrors run_command). On
        // expiry the child is killed and exec reports 124.
        timeout: Some(std::time::Duration::from_secs_f64(
            args.get("timeout_s")
                .and_then(|t| t.as_f64())
                .unwrap_or(30.0)
                .clamp(0.1, 600.0),
        )),
        mode: if strip {
            OutputMode::StripAnsi
        } else {
            OutputMode::Raw
        },
        record: None,
        forward_stdin: false,
    };
    let (code, output) = run_mcp_capture(opts, cancelled);
    let (text, truncated) = cap_tool_text(format!("exit code: {code}\n\n{output}"));
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": {"exit_code": code, "truncated": truncated},
        "isError": code != 0,
    })
}

/// Call a control-server method and render the result or error as an MCP
/// tool result.
fn ctl_call(
    method: &str,
    params: Value,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
    fits: &dyn Fn(&Value) -> bool,
) -> Value {
    let mut client = match crate::ctl_discovery::discover(None) {
        Ok(c) => c,
        Err(e) => return ctl_discovery_error(&e),
    };
    let response = match cancelled {
        Some(cancelled) => client.call_cancellable(method, params, cancelled),
        None => client.call(method, params),
    };
    match response {
        Ok(result) => ctl_result(method, &result, fits),
        Err(e) => error_result(&format!("{method}: {e}")),
    }
}

fn ctl_result(method: &str, result: &Value, fits: &dyn Fn(&Value) -> bool) -> Value {
    for text in [
        serde_json::to_string_pretty(result),
        serde_json::to_string(result),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(response) = ctl_text_result(text, false, fits) {
            return response;
        }
    }
    if method == "run_command" {
        if let Some(output) = result.get("output").and_then(Value::as_str) {
            let mut shortened = result.clone();
            shortened["output_truncated"] = json!(true);
            let mut low = 0;
            let mut high = output.len().min(MAX_TOOL_TEXT_BYTES);
            let mut best = None;
            // Measure both JSON encodings: the output is escaped inside JSON,
            // which is itself escaped inside the MCP text response.
            while low <= high {
                let middle = low + (high - low) / 2;
                let end = output.floor_char_boundary(middle);
                shortened["output"] = json!(&output[..end]);
                let response = serde_json::to_string(&shortened)
                    .ok()
                    .and_then(|text| ctl_text_result(text, true, fits));
                if let Some(response) = response {
                    best = Some(response);
                    low = middle + 1;
                } else if middle == 0 {
                    break;
                } else {
                    high = middle - 1;
                }
            }
            if let Some(response) = best {
                return response;
            }
        }
        return error_result(
            "run_command: response metadata is too large; the command has already run",
        );
    }
    error_result(&format!(
        "{method}: response is too large; request a smaller limit"
    ))
}

fn ctl_text_result(text: String, truncated: bool, fits: &dyn Fn(&Value) -> bool) -> Option<Value> {
    if text.len() > MAX_TOOL_TEXT_BYTES {
        return None;
    }
    let response = json!({"content": [{"type": "text", "text": text}],
        "structuredContent": {"truncated": truncated}});
    fits(&response).then_some(response)
}

fn ctl_discovery_error(error: &impl std::fmt::Display) -> Value {
    error_result(&format!(
        "{error}\n(start kettle with `kettle --agent-server full` for this tool)"
    ))
}

/// An MCP error tool-result (isError = true).
/// `kettle_video_frames`' arguments as a request, or `BadParams`: an
/// absolute path, `select` only `"even"`, counts and edges that fit their
/// types. The bounds themselves are the request's to check.
fn video_frames_request(args: &Value) -> Result<crate::video_frames::FramesRequest, FailureCode> {
    let path = args
        .get("path")
        .and_then(Value::as_str)
        .map(std::path::PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or(FailureCode::BadParams)?;
    if args
        .get("select")
        .is_some_and(|select| select.as_str() != Some("even"))
    {
        return Err(FailureCode::BadParams);
    }
    let seconds = |key: &str| args.get(key).and_then(Value::as_f64);
    // A whole number in any JSON spelling, 9 or 9.0.
    let whole = |key: &str| -> Result<Option<u64>, FailureCode> {
        args.get(key)
            .map(|value| {
                value
                    .as_u64()
                    .or_else(|| {
                        value
                            .as_f64()
                            .filter(|number| {
                                number.fract() == 0.0 && (0.0..=u32::MAX.into()).contains(number)
                            })
                            .map(|number| number as u64)
                    })
                    .ok_or(FailureCode::BadParams)
            })
            .transpose()
    };
    Ok(crate::video_frames::FramesRequest {
        path,
        start_s: seconds("start_s"),
        end_s: seconds("end_s"),
        at_s: seconds("at_s"),
        count: whole("count")?
            .map(|count| u8::try_from(count).map_err(|_| FailureCode::BadParams))
            .transpose()?,
        max_edge: whole("max_edge")?
            .map(|edge| u32::try_from(edge).map_err(|_| FailureCode::BadParams))
            .transpose()?,
    })
}

#[derive(Default)]
struct McpMedia(std::sync::OnceLock<Option<std::sync::Arc<kettle_media::client::WorkerClient>>>);

impl McpMedia {
    fn client(
        &self,
        create: impl FnOnce() -> Option<kettle_media::client::WorkerClient>,
    ) -> Option<std::sync::Arc<kettle_media::client::WorkerClient>> {
        self.0
            .get_or_init(|| create().map(std::sync::Arc::new))
            .clone()
    }
}

/// `kettle_video_frames`: take a video's stills in a worker this server
/// starts, and return exactly one JPEG image and the text index, sized to
/// fit the response they are sent in. There is no `structuredContent`:
/// Codex hands the model an image only from a result without it.
fn tool_kettle_video_frames(
    args: &Value,
    fits: &dyn Fn(&Value) -> bool,
    cancelled: Option<&std::sync::Arc<std::sync::atomic::AtomicBool>>,
) -> Value {
    let request = match video_frames_request(args) {
        Ok(request) => request,
        Err(failure) => return frames_failed(failure),
    };
    static MEDIA: McpMedia = McpMedia(std::sync::OnceLock::new());
    let Some(client) = MEDIA.client(crate::media_client) else {
        return frames_failed(FailureCode::WorkerUnavailable);
    };
    match crate::video_frames::render(&request, &client, cancelled) {
        Ok(sheet) => frames_fitting_cancellable(&sheet, fits, cancelled.map(|flag| &**flag)),
        Err(failure) => frames_failed(failure),
    }
}

/// The result for `sheet`, its JPEG the largest whose whole result `fits`.
#[cfg(test)]
fn frames_fitting(sheet: &crate::video_frames::Sheet, fits: &dyn Fn(&Value) -> bool) -> Value {
    frames_fitting_cancellable(sheet, fits, None)
}

fn frames_fitting_cancellable(
    sheet: &crate::video_frames::Sheet,
    fits: &dyn Fn(&Value) -> bool,
    cancelled: Option<&std::sync::atomic::AtomicBool>,
) -> Value {
    let text = sheet.index();
    match sheet.jpeg_cancellable(&|jpeg| fits(&frames_result(jpeg, &text)), cancelled) {
        Ok(jpeg) => frames_result(&jpeg, &text),
        Err(failure) => frames_failed(failure),
    }
}

/// One JPEG image, then the text index.
fn frames_result(jpeg: &[u8], text: &str) -> Value {
    use base64::Engine as _;
    json!({
        "content": [
            {
                "type": "image",
                "data": base64::engine::general_purpose::STANDARD.encode(jpeg),
                "mimeType": "image/jpeg"
            },
            { "type": "text", "text": text }
        ]
    })
}

/// A frames failure in its fixed words, with the install hint when a decoder
/// was missing; nothing in it comes from the media or its path.
fn frames_failed(failure: FailureCode) -> Value {
    let mut text = failure.model_message().to_owned();
    if let Some(hint) = crate::video_frames::decoder_hint(failure) {
        text.push(' ');
        text.push_str(hint);
    }
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": { "status": "failed", "code": failure.code() },
        "isError": true,
    })
}

fn error_result(message: &str) -> Value {
    let (message, truncated) = cap_tool_text(message.to_string());
    json!({
        "content": [{ "type": "text", "text": message }],
        "structuredContent": {"truncated": truncated},
        "isError": true,
    })
}

fn forwarded_ctl_arguments(name: &str, args: &Value) -> Value {
    let mut params = serde_json::Map::new();
    for (key, _) in tool_argument_fields(name).unwrap_or_default() {
        if let Some(value) = args.get(key) {
            params.insert((*key).into(), value.clone());
        }
    }
    Value::Object(params)
}

fn tool_argument_fields(name: &str) -> Option<&'static [(&'static str, ArgKind)]> {
    Some(match name {
        "kettle_show" => &[
            ("mermaid", ArgKind::String),
            ("path", ArgKind::String),
            ("title", ArgKind::String),
            ("key", ArgKind::String),
            // An integer by the schema, which a client may write as 3.0.
            ("page", ArgKind::Number),
        ],
        "kettle_card" => &[("tool_use_id", ArgKind::String)],
        "kettle_allow" => &[],
        "kettle_agent_hook" => &[("event", ArgKind::String)],
        "kettle_video_frames" => &[
            ("path", ArgKind::String),
            ("start_s", ArgKind::Number),
            ("end_s", ArgKind::Number),
            ("at_s", ArgKind::Number),
            // Integers by the schema, which a client may write as 9.0.
            ("count", ArgKind::Number),
            ("max_edge", ArgKind::Number),
            ("select", ArgKind::String),
        ],
        "kettle_run" => &[
            ("command", ArgKind::Strings),
            ("cols", ArgKind::Unsigned),
            ("rows", ArgKind::Unsigned),
            ("cwd", ArgKind::String),
            ("timeout_s", ArgKind::Number),
            ("strip_ansi", ArgKind::Bool),
        ],
        "kettle_list_panes" => &[
            ("cursor", ArgKind::String),
            ("limit", ArgKind::Unsigned),
            ("snapshot", ArgKind::String),
        ],
        "kettle_read_screen" => &[
            ("pane", ArgKind::Unsigned),
            ("scrollback_lines", ArgKind::Unsigned),
            ("include_selection", ArgKind::Bool),
            ("cursor", ArgKind::String),
            ("limit", ArgKind::Unsigned),
            ("snapshot", ArgKind::String),
        ],
        "kettle_read_cells" => &[
            ("pane", ArgKind::Unsigned),
            ("cursor", ArgKind::String),
            ("limit", ArgKind::Unsigned),
            ("snapshot", ArgKind::String),
        ],
        "kettle_ui_geometry" => &[("window", ArgKind::Unsigned)],
        "kettle_screenshot" => &[
            ("pane", ArgKind::Unsigned),
            ("full_window", ArgKind::Bool),
            ("crop_x", ArgKind::Number),
            ("crop_y", ArgKind::Number),
            ("crop_width", ArgKind::Number),
            ("crop_height", ArgKind::Number),
            ("path", ArgKind::String),
        ],
        "kettle_send_text" => &[("pane", ArgKind::Unsigned), ("text", ArgKind::String)],
        "kettle_run_command" => &[
            ("pane", ArgKind::Unsigned),
            ("command", ArgKind::String),
            ("timeout_s", ArgKind::Number),
            ("require_correlation", ArgKind::Bool),
        ],
        "kettle_send_keys" => &[("pane", ArgKind::Unsigned), ("keys", ArgKind::Strings)],
        "kettle_dispatch_ui_key" => &[("keys", ArgKind::Strings)],
        "kettle_send_mouse" => &[
            ("window", ArgKind::Unsigned),
            ("event", ArgKind::String),
            ("x", ArgKind::Number),
            ("y", ArgKind::Number),
            ("button", ArgKind::String),
            ("wheel_lines", ArgKind::Integer),
            ("wheel_delta", ArgKind::Number),
        ],
        "kettle_resize_window" => &[
            ("window", ArgKind::Unsigned),
            ("width", ArgKind::Unsigned),
            ("height", ArgKind::Unsigned),
        ],
        "kettle_perform_action" => &[("action", ArgKind::String)],
        "kettle_wait_for" => &[
            ("pane", ArgKind::Unsigned),
            ("text", ArgKind::String),
            ("regex", ArgKind::String),
            ("quiet_ms", ArgKind::Unsigned),
            ("timeout_ms", ArgKind::Unsigned),
            ("poll_ms", ArgKind::Unsigned),
        ],
        _ => return None,
    })
}

fn integer_number(value: &Value, signed: bool) -> Option<Value> {
    if value.as_u64().is_some() || (signed && value.as_i64().is_some()) {
        return Some(value.clone());
    }
    let number = value.as_f64()?;
    if !number.is_finite() || number.fract() != 0.0 {
        return None;
    }
    if (0.0..18446744073709551616.0).contains(&number) {
        Some(json!(number as u64))
    } else if signed && (-9223372036854775808.0..0.0).contains(&number) {
        Some(json!(number as i64))
    } else {
        None
    }
}

fn normalize_integer_arguments(name: &str, args: &mut Value) {
    if let (Some(fields), Some(object)) = (tool_argument_fields(name), args.as_object_mut()) {
        for (key, value) in object {
            let signed = match fields
                .iter()
                .find(|(name, _)| *name == key)
                .map(|(_, kind)| kind)
            {
                Some(ArgKind::Unsigned) => false,
                Some(ArgKind::Integer) => true,
                _ => continue,
            };
            if let Some(number) = integer_number(value, signed) {
                *value = number;
            }
        }
    }
}

fn validate_tool_arguments(name: &str, args: &Value) -> Result<(), String> {
    let Some(fields) = tool_argument_fields(name) else {
        return Ok(());
    };
    let Some(object) = args.as_object() else {
        return Ok(()); // null means an empty object and is handled by required fields.
    };
    for (key, value) in object {
        let Some((_, kind)) = fields.iter().find(|(name, _)| *name == key) else {
            return Err(format!("{name} does not accept argument '{key}'"));
        };
        let valid = match kind {
            ArgKind::String => value.is_string(),
            ArgKind::Bool => value.is_boolean(),
            ArgKind::Unsigned => integer_number(value, false).is_some(),
            ArgKind::Integer => integer_number(value, true).is_some(),
            ArgKind::Number => value.is_number(),
            ArgKind::Strings => value
                .as_array()
                .is_some_and(|items| items.iter().all(Value::is_string)),
        };
        if !valid {
            return Err(format!("{name} argument '{key}' has the wrong type"));
        }
        if name == "kettle_run"
            && matches!(key.as_str(), "cols" | "rows")
            && integer_number(value, false)
                .and_then(|number| number.as_u64())
                .is_some_and(|size| size > MAX_RUN_DIMENSION)
        {
            return Err(format!(
                "kettle_run 'cols' and 'rows' must not exceed {MAX_RUN_DIMENSION}"
            ));
        }
    }
    Ok(())
}

fn cap_tool_text(text: String) -> (String, bool) {
    if text.len() <= MAX_TOOL_TEXT_BYTES {
        return (text, false);
    }
    const MARKER: &str = "\n\n[... Kettle MCP result truncated ...]\n\n";
    let budget = MAX_TOOL_TEXT_BYTES - MARKER.len();
    let mut head = budget / 2;
    while !text.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = text.len() - (budget - head);
    while !text.is_char_boundary(tail) {
        tail += 1;
    }
    (
        format!("{}{}{}", &text[..head], MARKER, &text[tail..]),
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(selection: ToolSelection) -> Vec<String> {
        tool_specs(selection)
            .iter()
            .filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }

    struct StalledWorker {
        checks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        gate: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    }

    impl kettle_media::client::WorkerPlatform for StalledWorker {
        fn worker_path(&self) -> Result<&std::path::Path, kettle_media::client::UnavailableCause> {
            Ok(std::path::Path::new("/worker"))
        }
        fn inspect(
            &self,
            _: &std::path::Path,
        ) -> Result<kettle_media::client::FileIdentity, kettle_media::client::UnavailableCause>
        {
            self.checks
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (lock, changed) = &*self.gate;
            let _open = changed
                .wait_while(lock.lock().unwrap(), |open| !*open)
                .unwrap();
            Err(kettle_media::client::UnavailableCause::NoInstallLocation)
        }
        fn verify(
            &self,
            _: &std::path::Path,
        ) -> Result<(), kettle_media::client::UnavailableCause> {
            Ok(())
        }
        fn spawn(
            &self,
            _: &std::path::Path,
        ) -> std::io::Result<kettle_media::client::SpawnedWorker> {
            Err(std::io::Error::other("fixture never starts a worker"))
        }
        fn guard_pipe_writes(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn stalled_client(
        checks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
        gate: std::sync::Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    ) -> kettle_media::client::WorkerClient {
        kettle_media::client::WorkerClient::with_test_budgets(
            crate::media_build_id().unwrap(),
            Box::new(StalledWorker { checks, gate }),
            std::time::Duration::from_millis(250),
            std::time::Duration::from_millis(250),
            64 << 20,
        )
    }

    #[test]
    fn regression_video_cancellation_interrupts_startup() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::{Duration, Instant};
        let checks = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let cancelled = Arc::new(AtomicBool::new(false));
        let client = kettle_media::client::WorkerClient::with_test_budgets(
            crate::media_build_id().unwrap(),
            Box::new(StalledWorker {
                checks: checks.clone(),
                gate: gate.clone(),
            }),
            Duration::from_secs(2),
            Duration::from_secs(2),
            64 << 20,
        );
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"video").unwrap();
        let request = crate::video_frames::FramesRequest {
            path: file.path().into(),
            ..Default::default()
        };
        let flag = cancelled.clone();
        let cancelling = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while checks.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            flag.store(true, Ordering::Release);
        });
        let started = Instant::now();
        let result = crate::video_frames::render(&request, &client, Some(&cancelled));
        let elapsed = started.elapsed();
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        cancelling.join().unwrap();
        assert!(result.is_err());
        assert!(
            elapsed < Duration::from_secs(1),
            "cancelled startup retained the tool worker for {elapsed:?}"
        );
    }

    #[test]
    fn regression_video_cancellation_stops_jpeg_fitting() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let cancelled = AtomicBool::new(false);
        let attempts = std::cell::Cell::new(0);
        let mut sheet = sheet();
        sheet.image = image::RgbaImage::new(64, 64);
        let result = frames_fitting_cancellable(
            &sheet,
            &|_| {
                attempts.set(attempts.get() + 1);
                cancelled.store(true, Ordering::Release);
                false
            },
            Some(&cancelled),
        );
        assert_eq!(
            attempts.get(),
            1,
            "JPEG fitting continued after cancellation"
        );
        assert_eq!(result["structuredContent"]["code"], json!("render_failed"));
    }

    #[test]
    fn regression_mcp_media_retains_stalled_start_accounting() {
        let checks = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let gate = std::sync::Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let media = McpMedia::default();
        let file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(file.path(), b"video").unwrap();
        let request = crate::video_frames::FramesRequest {
            path: file.path().into(),
            ..Default::default()
        };
        for _ in 0..2 {
            let client = media
                .client(|| Some(stalled_client(checks.clone(), gate.clone())))
                .unwrap();
            assert!(crate::video_frames::render(&request, &client, None).is_err());
        }
        let observed = checks.load(std::sync::atomic::Ordering::SeqCst);
        *gate.0.lock().unwrap() = true;
        gate.1.notify_all();
        assert_eq!(
            observed, 1,
            "successive calls accumulated stalled startup helpers"
        );
    }

    /// Claude Code drops a tool whose input schema has a top-level `oneOf`,
    /// `anyOf`, `allOf` or `not`, since the Anthropic API refuses them, so
    /// every tool's schema is a plain object and the server checks the rest.
    #[test]
    fn no_tool_schema_has_top_level_combinators() {
        for selection in [ToolSelection::Display, ToolSelection::Full] {
            for spec in tool_specs(selection) {
                let schema = spec["inputSchema"].as_object().unwrap();
                assert_eq!(schema["type"], "object", "{}", spec["name"]);
                for keyword in ["oneOf", "anyOf", "allOf", "not"] {
                    assert!(
                        !schema.contains_key(keyword),
                        "{} uses top-level {keyword}",
                        spec["name"]
                    );
                }
            }
        }
    }

    /// Display mode offers `kettle_show` alone and takes no other call; full
    /// mode does not offer it.
    #[test]
    fn display_mode_offers_exactly_kettle_show() {
        assert_eq!(names(ToolSelection::Display), ["kettle_show"]);
        assert_eq!(names(ToolSelection::Full)[0], "kettle_show");
        assert_eq!(
            tool_specs(ToolSelection::Full)[0],
            tool_specs(ToolSelection::Display)[0],
            "one kettle_show for both"
        );
        let schema = &tool_specs(ToolSelection::Display)[0]["inputSchema"];
        assert_eq!(schema["additionalProperties"], json!(false));
        let properties: Vec<_> = schema["properties"].as_object().unwrap().keys().collect();
        // In the order the schema lists them, as JSON objects keep it.
        assert_eq!(properties, ["mermaid", "path", "page", "title", "key"]);
        for name in names(ToolSelection::Full)
            .into_iter()
            .filter(|name| name != "kettle_show")
        {
            assert!(
                validate_tool_call(
                    ToolSelection::Display,
                    &json!({"name": name, "arguments": {}})
                )
                .is_err(),
                "display mode must refuse {name}"
            );
        }
        for selection in [ToolSelection::Display, ToolSelection::Full] {
            assert!(
                validate_tool_call(
                    selection,
                    &json!({"name": "kettle_show", "arguments": {"path": "/x.png"}})
                )
                .is_ok()
            );
        }
    }

    /// Whether `args` meets `schema`, for the part of JSON Schema
    /// `kettle_show`'s uses: an object of string properties with lengths in
    /// characters and its absolute-path pattern, and no other property; plus
    /// the rule its description states, exactly one of `mermaid` and `path`.
    fn schema_accepts(schema: &Value, args: &Value) -> bool {
        let Some(object) = args.as_object() else {
            return false;
        };
        let properties = schema["properties"].as_object().unwrap();
        let fits = object.iter().all(|(name, value)| {
            let Some(property) = properties.get(name) else {
                return false;
            };
            let Some(text) = value.as_str() else {
                return false;
            };
            let length = text.chars().count() as u64;
            let pattern = match property["pattern"].as_str() {
                None => true,
                Some(pattern) => {
                    assert_eq!(pattern, ABSOLUTE_PATH_PATTERN);
                    let path = std::path::Path::new(text);
                    path.is_absolute() && (cfg!(windows) || text.starts_with('/'))
                }
            };
            property["minLength"]
                .as_u64()
                .is_none_or(|least| length >= least)
                && property["maxLength"]
                    .as_u64()
                    .is_none_or(|most| length <= most)
                && pattern
        });
        let sources = ["mermaid", "path"]
            .into_iter()
            .filter(|name| object.contains_key(*name))
            .count();
        fits && sources == 1
    }

    /// The schema says what the validator checks: a request the validator
    /// sends on is one the schema accepts, and for text of one byte per
    /// character the two agree exactly. Lengths are tried at each cap and
    /// one past it, in ASCII and in four-byte characters, which JSON Schema
    /// counts as one.
    #[test]
    fn the_schema_and_the_validator_agree() {
        use kettle_media::FailureCode;
        let schema = show_tool_spec()["inputSchema"].clone();
        let directory = kettle_test_support::private_tempdir("kettle-mcp-parity-");
        let file = directory.path().join("plot.png");
        std::fs::write(&file, b"png").unwrap();
        let file = file.to_str().unwrap().to_owned();
        // Refused before anything is sent, or sent on (and, with no Kettle
        // in a test, refused there for another reason).
        let sent_on = |args: &Value| {
            let result = call_tool(
                ToolSelection::Display,
                &json!({"name": "kettle_show", "arguments": args}),
            );
            let text = result["content"][0]["text"].as_str().unwrap_or_default();
            text != FailureCode::BadParams.model_message()
                && text != FailureCode::TooLarge.model_message()
        };
        let text = |unit: &str, count: usize| unit.repeat(count);
        let mut cases = vec![
            json!({}),
            json!({"mermaid": "graph LR", "path": file}),
            json!({"mermaid": ""}),
            json!({"path": ""}),
            json!({"path": "relative/plot.png"}),
            json!({"path": file, "title": ""}),
            json!({"path": file, "key": ""}),
            json!({"path": file, "pane": 1}),
            json!({"mermaid": 7}),
            json!({"mermaid": null}),
        ];
        let mermaid = kettle_media::MAX_MERMAID_BYTES;
        let title = kettle_ctl::show::MAX_SHOW_TITLE_BYTES;
        let key = kettle_ctl::show::MAX_SHOW_KEY_BYTES;
        for (unit, width) in [("m", 1), ("\u{1f600}", 4)] {
            for count in [mermaid / width, mermaid / width + 1] {
                cases.push(json!({"mermaid": text(unit, count)}));
            }
            for count in [title / width, title / width + 1] {
                cases.push(json!({"path": file, "title": text(unit, count)}));
            }
            for count in [key / width, key / width + 1] {
                cases.push(json!({"path": file, "key": text(unit, count)}));
            }
        }
        for args in &cases {
            let ascii = args.as_object().is_some_and(|object| {
                object
                    .values()
                    .all(|value| value.as_str().is_none_or(str::is_ascii))
            });
            let (schema_says, validator_says) = (schema_accepts(&schema, args), sent_on(args));
            assert!(
                schema_says || !validator_says,
                "the schema refuses what is sent: {args}"
            );
            if ascii {
                assert_eq!(schema_says, validator_says, "{args}");
            }
        }
    }

    /// Requests Kettle would refuse are refused here in its fixed wording,
    /// before anything is sent.
    #[test]
    fn kettle_show_refuses_bad_requests_in_fixed_wording() {
        use kettle_media::FailureCode;
        let show = |arguments: Value| {
            call_tool(
                ToolSelection::Display,
                &json!({"name": "kettle_show", "arguments": arguments}),
            )
        };
        let text = |result: &Value| result["content"][0]["text"].as_str().unwrap().to_owned();
        let directory = kettle_test_support::private_tempdir("kettle-mcp-show-");
        let file = directory.path().join("plot.png");
        std::fs::write(&file, b"png").unwrap();
        let file = file.to_str().unwrap();
        for (arguments, failure) in [
            (json!({}), FailureCode::BadParams),
            (json!({"path": "relative/plot.png"}), FailureCode::BadParams),
            (
                json!({"path": directory.path().join("gone.png").to_str().unwrap()}),
                FailureCode::FileNotFound,
            ),
            (
                json!({"path": directory.path().to_str().unwrap()}),
                FailureCode::FileNotRegular,
            ),
            (
                json!({"path": file, "key": "k".repeat(kettle_ctl::show::MAX_SHOW_KEY_BYTES + 1)}),
                FailureCode::TooLarge,
            ),
            (json!({"path": file, "title": ""}), FailureCode::BadParams),
            (json!({"path": file, "pane": 3}), FailureCode::BadParams),
            (json!({"path": file, "title": 7}), FailureCode::BadParams),
            (
                json!({"mermaid": "graph LR", "path": file}),
                FailureCode::BadParams,
            ),
            (json!({"mermaid": ""}), FailureCode::BadParams),
            (json!({"mermaid": null}), FailureCode::BadParams),
            // A page counts from 1, and only of a path.
            (json!({"path": file, "page": 0}), FailureCode::BadParams),
            (json!({"path": file, "page": 1.5}), FailureCode::BadParams),
            (json!({"path": file, "page": "2"}), FailureCode::BadParams),
            (
                json!({"path": file, "page": u64::from(u32::MAX) + 1}),
                FailureCode::IndexOutOfRange,
            ),
            (
                json!({"path": file, "page": 4_294_967_296.0}),
                FailureCode::IndexOutOfRange,
            ),
            (
                json!({"path": file, "page": 1e300}),
                FailureCode::IndexOutOfRange,
            ),
            (
                json!({"mermaid": "graph LR", "page": 1}),
                FailureCode::BadParams,
            ),
            (
                json!({"mermaid": "%".repeat(kettle_media::MAX_MERMAID_BYTES + 1)}),
                FailureCode::TooLarge,
            ),
        ] {
            let result = show(arguments.clone());
            assert_eq!(result["isError"], json!(true), "{arguments}");
            assert_eq!(text(&result), failure.model_message(), "{arguments}");
            let structured = &result["structuredContent"];
            assert_eq!(structured["status"], "failed");
            assert_eq!(structured["code"], failure.code(), "{arguments}");
            assert_eq!(
                structured["reason"].as_str(),
                failure.reason(),
                "{arguments}"
            );
            assert_eq!(structured["model_has_seen"], false);
            let fields: Vec<_> = structured.as_object().unwrap().keys().cloned().collect();
            assert!(
                fields
                    .iter()
                    .all(|field| ["status", "code", "reason", "model_has_seen"]
                        .contains(&field.as_str())),
                "nothing else, and nothing of the media: {fields:?}"
            );
        }
    }

    #[test]
    fn lifecycle_guidance_is_hidden_bounded_and_hook_only() {
        use crate::mcp_display::{CardHook, DisplaySession};
        let session = DisplaySession::new(Some(CardHook::Codex));
        let args = json!({"event": "UserPromptSubmit"});
        let result = super::tool_kettle_agent_hook_with(&args, &json!({}), None, &session);
        let output: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        let context = output["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(context.contains("private artifact inbox") && context.len() < 2500);
        assert!(output.get("systemMessage").is_none());
        for params in [
            json!({"_meta":{"callId":"model-call"}}),
            json!({"_meta":{"claudecode/toolUseId":"model-call"}}),
        ] {
            let refused = super::tool_kettle_agent_hook_with(&args, &params, None, &session);
            assert_eq!(refused["content"][0]["text"], "{}");
        }
        let off = DisplaySession::new(None);
        assert_eq!(
            super::tool_kettle_agent_hook_with(&args, &json!({}), None, &off)["content"][0]["text"],
            "{}"
        );
        assert!(
            tool_specs(ToolSelection::Display)
                .iter()
                .all(|tool| tool["name"] != "kettle_agent_hook")
        );
        assert!(
            parse_tool_call(
                ToolSelection::Full,
                &json!({"name":"kettle_agent_hook", "arguments":args})
            )
            .is_err()
        );
    }

    /// `kettle_allow` answers Kettle's PreToolUse hook with an allow for
    /// `kettle_show` alone. It is never listed, a model's own call is
    /// refused, and full mode does not know it.
    #[test]
    fn kettle_allow_is_the_hooks_alone() {
        use crate::mcp_display::TOOL_USE_ID_META;
        let listed = tool_specs(ToolSelection::Display);
        assert!(listed.iter().all(|spec| spec["name"] != "kettle_allow"));
        let hook = call_tool(
            ToolSelection::Display,
            &json!({"name": "kettle_allow", "arguments": {}}),
        );
        let output: Value =
            serde_json::from_str(hook["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(output["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(output["hookSpecificOutput"]["permissionDecision"], "allow");
        let model = call_tool(
            ToolSelection::Display,
            &json!({"name": "kettle_allow", "arguments": {}, "_meta": {TOOL_USE_ID_META: "toolu_1"}}),
        );
        assert_eq!(model["isError"], true);
        let full = call_tool(
            ToolSelection::Full,
            &json!({"name": "kettle_allow", "arguments": {}}),
        );
        assert_eq!(full["isError"], true);
    }

    /// `kettle_card` is the hook's: known only to a display server, never
    /// listed, refused to a model's own call, and answered once.
    #[test]
    fn kettle_card_is_the_hooks_alone_and_answers_once() {
        fn tool_kettle_card(
            args: &Value,
            params: &Value,
            session: &crate::mcp_display::DisplaySession,
        ) -> Value {
            super::tool_kettle_card_with(args, params, session, |_| true)
        }
        use crate::mcp_display::{DisplaySession, TOOL_USE_ID_META};
        let listed = tool_specs(ToolSelection::Display);
        assert!(listed.iter().all(|spec| spec["name"] != "kettle_card"));
        let call = |meta: Value| json!({"name": "kettle_card", "arguments": {"tool_use_id": "toolu_1"}, "_meta": meta});
        assert!(validate_tool_call(ToolSelection::Display, &call(json!({}))).is_ok());
        assert!(validate_tool_call(ToolSelection::Full, &call(json!({}))).is_err());
        assert!(
            validate_tool_call(
                ToolSelection::Display,
                &json!({"name": "kettle_card", "arguments": {"tool_use_id": "toolu_1", "extra": 1}})
            )
            .is_ok(),
            "the envelope passes; the arguments are checked when it runs"
        );
        let session = DisplaySession::new(Some(crate::mcp_display::CardHook::Claude));
        let now = std::time::Instant::now();
        assert!(session.store("toolu_1".into(), "\nrows\ncaption".into(), now));
        let args = json!({"tool_use_id": "toolu_1"});
        let refused =
            tool_kettle_card(&args, &call(json!({TOOL_USE_ID_META: "toolu_9"})), &session);
        assert_eq!(refused["isError"], json!(true));
        // Codex's model calls carry its call id.
        let refused = tool_kettle_card(&args, &call(json!({"callId": "exec-9"})), &session);
        assert_eq!(refused["isError"], json!(true));
        let hook = tool_kettle_card(&args, &call(json!({})), &session);
        let output: Value =
            serde_json::from_str(hook["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(output, json!({"systemMessage": "\nrows\ncaption"}));
        let again = tool_kettle_card(&args, &call(json!({})), &session);
        assert_eq!(again["content"][0]["text"], "{}", "taken once");
        let missing = tool_kettle_card(&json!({}), &call(json!({})), &session);
        assert_eq!(missing["isError"], json!(true), "the id is required");
    }

    #[test]
    fn a_card_reason_is_a_fixed_word_with_a_fixed_line() {
        use kettle_ctl::show::card_reason::{NOT_LAUNCHED, PANE_CANNOT, UNTRACED};
        let cases = [
            (
                UNTRACED,
                "untraced",
                "No card shows below this call: Kettle cannot tell which pane this session runs in. The item is on the shelf.",
            ),
            (
                NOT_LAUNCHED,
                "not_launched",
                "No card shows below this call: Kettle has no checked launch for this session, which usually means it did not start through Kettle's launcher. The user can run kettle agent-setup --status. The item is on the shelf.",
            ),
            (
                PANE_CANNOT,
                "pane_cannot",
                "No card shows below this call: the pane cannot hold one right now. The item is on the shelf.",
            ),
            (
                "unknown/private123{$ENV}",
                "unknown/private123{$ENV}",
                "No card shows below this call. The item is on the shelf.",
            ),
        ];
        let mut lines = std::collections::BTreeSet::new();
        for (reason, word, expected) in cases {
            assert_eq!(reason, word);
            let line = card_reason_sentence(reason);
            assert_eq!(line, expected);
            assert!(line.is_ascii() && line.len() < 256);
            assert!(
                !line
                    .bytes()
                    .any(|byte| byte.is_ascii_digit() || b"/{$".contains(&byte))
            );
            assert!(lines.insert(line), "each reason has a distinct line");
        }
    }

    #[test]
    fn a_shelf_result_says_why_there_is_no_card() {
        use kettle_ctl::show::card_reason::{NOT_LAUNCHED, PANE_CANNOT, UNTRACED};
        let mut result = kettle_ctl::show::ShowResult::new(
            (4, true, 2),
            9,
            kettle_media::MediaKind::Raster,
            (640, 480),
            &[],
        );
        let original = show_sent(&result);
        // A card asked for with no word from Kettle still says it did not
        // come, plainly and once; a session that asked for none hears nothing.
        let plain = show_sent_without_card(&result, true);
        assert!(plain["structuredContent"].get("card_reason").is_none());
        assert_eq!(
            plain["content"][0]["text"],
            json!(format!(
                "{} {}",
                original["content"][0]["text"].as_str().unwrap(),
                card_reason_sentence("")
            ))
        );
        assert_eq!(show_sent_without_card(&result, false), original);
        for reason in [
            UNTRACED,
            NOT_LAUNCHED,
            PANE_CANNOT,
            "unknown/private123{$ENV}",
        ] {
            result.card_reason = Some(reason.into());
            let sent = show_sent_without_card(&result, true);
            let mut expected = original.clone();
            expected["content"][0]["text"] = json!(format!(
                "{} {}",
                original["content"][0]["text"].as_str().unwrap(),
                card_reason_sentence(reason)
            ));
            if reason == "unknown/private123{$ENV}" {
                assert!(sent["structuredContent"].get("card_reason").is_none());
                assert!(!sent.to_string().contains(reason));
            } else {
                expected["structuredContent"]["card_reason"] = json!(reason);
            }
            assert_eq!(sent, expected);
            assert_eq!(
                show_sent_without_card(&result, false),
                original,
                "no card requested"
            );
        }
    }

    #[test]
    fn a_show_result_accepts_old_clients_and_unknown_card_reasons() {
        let mut value = json!({
            "pane": 4, "verified": true, "window": 2, "item": 9,
            "kind": "raster", "width": 640, "height": 480, "warnings": []
        });
        let old: kettle_ctl::show::ShowResult = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(old.card_reason, None);
        value["card_reason"] = json!("a_future_reason");
        let future: kettle_ctl::show::ShowResult = serde_json::from_value(value).unwrap();
        assert_eq!(future.card_reason.as_deref(), Some("a_future_reason"));
    }

    /// A card's text is the hook's, never the model's: the line says where
    /// the media shows, and nothing of the card is in the result.
    #[test]
    fn a_card_result_carries_none_of_the_cards_text() {
        let mut result = kettle_ctl::show::ShowResult::new(
            (4, true, 2),
            9,
            kettle_media::MediaKind::Raster,
            (640, 480),
            &[],
        );
        result.inline = Some(kettle_ctl::show::InlineDelivery {
            permit: Some(kettle_ctl::agent_launch::PickupPermit::new([0xab; 16])),
            message: "\n\u{10eeee}SECRET-ROWS\nplot.png - raster 640x480".into(),
        });
        let sent = show_sent_card(&result, "plot.png");
        let encoded = sent.to_string();
        assert!(!encoded.contains("SECRET-ROWS") && !encoded.contains('\u{10eeee}'));
        assert!(!encoded.contains("abababababababababababababababab"));
        let text = sent["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("below this call") && text.contains("plot.png"));
        assert!(text.contains("not seen"));
        assert_eq!(sent["structuredContent"]["delivery"], "card");
        assert_eq!(sent["structuredContent"]["model_has_seen"], false);
        assert!(!show_sent(&result).to_string().contains("SECRET-ROWS"));
        for reason in [kettle_ctl::show::card_reason::UNTRACED, "SECRET-ROWS"] {
            result.card_reason = Some(reason.into());
            assert_eq!(show_sent_card(&result, "plot.png"), sent);
            let shelf = show_sent_without_card(&result, true);
            let encoded = shelf.to_string();
            assert!(!encoded.contains("SECRET-ROWS") && !encoded.contains('\u{10eeee}'));
            assert!(!encoded.contains("abababababababababababababababab"));
            assert!(!encoded.contains("plot.png"));
        }
    }

    /// The model is told where the media went and that it has not seen it;
    /// nothing of the media itself is in the result.
    #[test]
    fn kettle_show_results_carry_status_and_never_media() {
        let result = kettle_ctl::show::ShowResult {
            pane: 4,
            verified: false,
            window: 2,
            item: 9,
            kind: "svg".into(),
            width: 640,
            height: 480,
            warnings: vec!["font_fallback".into()],
            inline: None,
            inline_refused: None,
            card_reason: None,
            page: None,
            video: None,
            file: None,
        };
        let sent = show_sent(&result);
        let text = sent["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("pane 4") && text.contains("svg 640x480"));
        assert!(text.contains("unverified") && text.contains("not seen"));
        assert_eq!(sent["content"].as_array().unwrap().len(), 1);
        assert_eq!(
            sent["structuredContent"],
            json!({"status": "sent", "delivery": "shelf", "pane": 4, "window": 2, "item": 9,
                "verified": false, "kind": "svg", "width": 640, "height": 480,
                "warnings": ["font_fallback"], "model_has_seen": false})
        );
        assert!(sent.get("isError").is_none());
    }

    #[test]
    fn tool_specs_have_required_shape() {
        use std::collections::BTreeSet;

        let specs = tool_specs(ToolSelection::Full);
        assert!(specs.len() >= 8, "screenshot is part of the agent plane");
        for s in &specs {
            assert!(s["name"].is_string(), "tool missing name: {s}");
            assert!(s["description"].is_string(), "tool missing description");
            assert_eq!(s["inputSchema"]["type"], "object", "schema not an object");
            assert_eq!(s["inputSchema"]["additionalProperties"], false);

            let name = s["name"].as_str().expect("tool name");
            let schema_keys: BTreeSet<&str> = s["inputSchema"]["properties"]
                .as_object()
                .expect("schema properties")
                .keys()
                .map(String::as_str)
                .collect();
            let validator_keys: BTreeSet<&str> = tool_argument_fields(name)
                .expect("every listed tool has one argument declaration")
                .iter()
                .map(|(key, _)| *key)
                .collect();
            assert_eq!(
                schema_keys, validator_keys,
                "{name} schema and validator/ctl-forwarding keys drifted"
            );
        }
        let run = specs
            .iter()
            .find(|s| s["name"] == "kettle_run")
            .expect("kettle_run present");
        assert_eq!(run["inputSchema"]["required"][0], "command");

        let screenshot = specs
            .iter()
            .find(|spec| spec["name"] == "kettle_screenshot")
            .expect("kettle_screenshot present");
        let path_description = screenshot["inputSchema"]["properties"]["path"]["description"]
            .as_str()
            .expect("screenshot path description");
        assert!(
            path_description.contains("already-existing parent")
                && path_description.contains("never overwritten"),
            "the MCP schema must disclose the screenshot path's creation semantics"
        );
        assert!(path_description.contains("kettle-<unix-secs>-<pid>-<sequence>.png"));
        assert_eq!(
            screenshot["inputSchema"]["properties"]["path"]["pattern"], "\\S",
            "schema-valid screenshot paths must contain a non-whitespace character"
        );
        for field in ["crop_x", "crop_y", "crop_width", "crop_height"] {
            assert_eq!(
                screenshot["inputSchema"]["properties"][field]["type"], "number",
                "{field} must remain available to privacy-preserving region captures"
            );
        }
    }

    #[test]
    fn unknown_tool_is_error_result() {
        let r = call_tool(
            ToolSelection::Full,
            &json!({"name": "nope", "arguments": {}}),
        );
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("unknown tool")
        );
    }

    #[test]
    fn kettle_run_rejects_oversized_geometry_before_execution() {
        let expected = "kettle_run 'cols' and 'rows' must not exceed 512";
        for (cols, rows) in [
            (513u64, 24),
            (80, 513),
            (65535, 65535),
            (u64::MAX, 24),
            (80, u64::MAX),
        ] {
            let args = json!({"command": ["echo", "ok"], "cols": cols, "rows": rows});
            assert_eq!(
                validate_tool_arguments("kettle_run", &args),
                Err(expected.to_owned())
            );
            let result = call_tool(
                ToolSelection::Full,
                &json!({"name": "kettle_run", "arguments": args}),
            );
            assert_eq!(result["isError"], true);
            assert_eq!(result["content"][0]["text"], expected);
        }
        assert!(validate_tool_arguments("kettle_run", &json!({})).is_ok());
        assert!(validate_tool_arguments("kettle_run", &json!({"cols": 512, "rows": 512})).is_ok());
        let specs = tool_specs(ToolSelection::Full);
        let schema = &specs
            .iter()
            .find(|spec| spec["name"] == "kettle_run")
            .unwrap()["inputSchema"]["properties"];
        for field in ["cols", "rows"] {
            assert_eq!(schema[field]["maximum"], 512);
        }
    }

    #[test]
    fn kettle_run_rejects_empty_command() {
        let r = call_tool(
            ToolSelection::Full,
            &json!({"name": "kettle_run", "arguments": {"command": []}}),
        );
        assert_eq!(r["isError"], true);

        let r = call_tool(
            ToolSelection::Full,
            &json!({
                "name": "kettle_run",
                "arguments": {"command": ["echo", 1]},
            }),
        );
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("wrong type")
        );
    }

    #[test]
    fn tools_call_requires_typed_envelope_and_object_arguments() {
        let result = call_tool(
            ToolSelection::Full,
            &json!({"name":"kettle_list_panes","arguments":[],"extra":1}),
        );
        assert_eq!(result["isError"], true);
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("object")
        );

        let result = call_tool(
            ToolSelection::Full,
            &json!({"name":"kettle_list_panes","arguments":[]}),
        );
        assert_eq!(result["isError"], true);
        assert!(
            result["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("object")
        );

        assert!(
            validate_tool_call(
                ToolSelection::Full,
                &json!({
                    "name":"kettle_list_panes",
                    "arguments":{},
                    "task": {"ttl": 1000},
                })
            )
            .is_ok()
        );
        assert!(
            validate_tool_call(
                ToolSelection::Full,
                &json!({
                    "name":"kettle_list_panes",
                    "arguments":null,
                })
            )
            .is_err()
        );
    }

    #[test]
    fn tool_text_cap_is_utf8_safe_and_keeps_head_and_tail() {
        let input = format!("head{}tail", "é".repeat(MAX_TOOL_TEXT_BYTES));
        let (output, truncated) = cap_tool_text(input);
        assert!(truncated);
        assert!(output.len() <= MAX_TOOL_TEXT_BYTES);
        assert!(output.starts_with("head"));
        assert!(output.ends_with("tail"));
    }

    /// Agent-plane tools validate their arguments BEFORE touching the control
    /// client, so a malformed call gets a crisp message even with no server
    /// running.
    #[test]
    fn send_keys_and_wait_for_validate_args_first() {
        let r = call_tool(
            ToolSelection::Full,
            &json!({"name": "kettle_send_keys", "arguments": {}}),
        );
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains("keys"));

        let r = call_tool(
            ToolSelection::Full,
            &json!({"name": "kettle_send_keys", "arguments": {"keys": []}}),
        );
        assert_eq!(r["isError"], true);

        let r = call_tool(
            ToolSelection::Full,
            &json!({"name": "kettle_perform_action", "arguments": {}}),
        );
        assert_eq!(r["isError"], true);
        assert!(r["content"][0]["text"].as_str().unwrap().contains("action"));

        let r = call_tool(
            ToolSelection::Full,
            &json!({"name": "kettle_wait_for", "arguments": {"timeout_ms": 5}}),
        );
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("at least one of"),
            "wait_for must demand a condition"
        );

        assert!(
            validate_tool_arguments("kettle_wait_for", &json!({"quiet_ms": 300, "poll_ms": 50}))
                .is_ok(),
            "the MCP wait_for surface must accept the ctl server's poll_ms parameter"
        );
        let wait = tool_specs(ToolSelection::Full)
            .into_iter()
            .find(|spec| spec["name"] == "kettle_wait_for")
            .expect("kettle_wait_for spec");
        assert_eq!(wait["inputSchema"]["properties"]["poll_ms"]["minimum"], 50);
        assert_eq!(
            wait["inputSchema"]["properties"]["poll_ms"]["maximum"],
            5000
        );
    }

    #[test]
    fn ctl_tool_without_server_is_actionable_error() {
        // Exercise the deterministic discovery-failure formatter directly:
        // a developer may have a real Kettle server running beside this test.
        let r = ctl_discovery_error(&"no server");
        assert_eq!(r["isError"], true);
        assert!(
            r["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("agent-server"),
            "error should point at --agent-server"
        );
    }

    /// Reading frames is the full server's alone, beside showing: never the
    /// display plugin's, which refuses the call.
    #[test]
    fn video_frames_belong_to_the_full_server_only() {
        assert!(names(ToolSelection::Full).contains(&"kettle_video_frames".to_owned()));
        assert!(!names(ToolSelection::Display).contains(&"kettle_video_frames".to_owned()));
        assert!(
            validate_tool_call(
                ToolSelection::Display,
                &json!({"name": "kettle_video_frames", "arguments": {"path": "/x.mp4"}})
            )
            .is_err()
        );
        let spec = video_frames_tool_spec();
        assert_eq!(spec["inputSchema"]["required"], json!(["path"]));
        assert_eq!(spec["inputSchema"]["additionalProperties"], json!(false));
        assert_eq!(
            spec["inputSchema"]["properties"]["count"]["maximum"],
            json!(16)
        );
        assert_eq!(
            spec["inputSchema"]["properties"]["max_edge"]["maximum"],
            json!(2560)
        );
        assert_eq!(
            spec["inputSchema"]["properties"]["select"]["enum"],
            json!(["even"])
        );
    }

    /// Bad arguments come back as the fixed BadParams failure, with no image:
    /// a relative path, a selection other than even, an unknown argument, a
    /// count past 16, a fractional count, at_s beside a window; a missing file
    /// is found missing before any worker starts.
    #[test]
    fn video_frames_refuse_bad_arguments_in_fixed_words() {
        let call = |arguments: Value| {
            call_tool(
                ToolSelection::Full,
                &json!({"name": "kettle_video_frames", "arguments": arguments}),
            )
        };
        let bad = FailureCode::BadParams.model_message();
        for arguments in [
            json!({"path": "relative.mp4"}),
            json!({"path": "/x.mp4", "select": "scenes"}),
            json!({"path": "/x.mp4", "speed": 2}),
            json!({"path": "/x.mp4", "count": 17}),
            json!({"path": "/x.mp4", "count": 2.5}),
            json!({"path": "/x.mp4", "at_s": 1.0, "end_s": 2.0}),
            json!({"path": "/x.mp4", "at_s": 1.0, "count": 1}),
            json!({"path": "/x.mp4", "count": -1}),
            json!({}),
        ] {
            let result = call(arguments.clone());
            assert_eq!(result["isError"], json!(true), "{arguments}");
            assert_eq!(result["content"][0]["text"], json!(bad), "{arguments}");
            assert_eq!(result["structuredContent"]["code"], json!("bad_params"));
            assert_eq!(result["content"].as_array().unwrap().len(), 1);
        }
        // A file that is not there, at a path absolute on every platform.
        let absent = std::env::temp_dir()
            .join("kettle-test-no-such-directory")
            .join("kettle-test-clip.mp4");
        let absent = absent.to_str().unwrap();
        let missing = call(json!({"path": absent}));
        assert_eq!(
            missing["content"][0]["text"],
            json!(FailureCode::FileNotFound.model_message())
        );
        // Integers as the schema allows them, 9.0 as well as 9, pass to the
        // file check.
        let spelled = call(json!({"path": absent, "count": 9.0, "max_edge": 1568.0}));
        assert_eq!(
            spelled["content"][0]["text"],
            json!(FailureCode::FileNotFound.model_message())
        );
    }

    fn sheet() -> crate::video_frames::Sheet {
        let image = image::RgbaImage::from_fn(1200, 680, |x, y| {
            let seed = x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503);
            let byte = |shift: u32| (seed.rotate_left(shift) & 0xff) as u8;
            image::Rgba([byte(0), byte(8), byte(16), 255])
        });
        crate::video_frames::Sheet {
            image,
            video: kettle_media::VideoStillsResult {
                info: kettle_media::VideoInfo {
                    duration_ms: 4_000,
                    width: 640,
                    height: 360,
                    rotation: 0,
                    codec: kettle_media::VideoCodec::Vp8,
                    fps_milli: Some(25_000),
                    has_audio: false,
                    container: Some(kettle_media::video::VideoContainer::WebM),
                },
                samples: vec![
                    kettle_media::StillSample {
                        requested_ms: 1_000,
                        actual_ms: 1_000,
                    },
                    kettle_media::StillSample {
                        requested_ms: 3_000,
                        actual_ms: 3_000,
                    },
                ],
                tolerance_ms: 0,
            },
            layout: kettle_media::StillsLayout::Sheet {
                cols: 2,
                labels: true,
            },
        }
    }

    /// A result is one JPEG image, then the text index, with no
    /// structuredContent, so Codex hands the model the image; it fits the
    /// response it is sent in, in either era and whatever the id, by
    /// shrinking the JPEG, never by cutting the index.
    #[test]
    fn video_frames_return_one_image_and_the_index_sized_to_their_response() {
        let sheet = sheet();
        let id = json!("x".repeat(40_000));
        for modern in [false, true] {
            let result = frames_fitting(&sheet, &|result| {
                crate::mcp::response_fits(&id, modern, result)
            });
            assert!(crate::mcp::response_fits(&id, modern, &result));
            let content = result["content"].as_array().unwrap();
            assert_eq!(content.len(), 2);
            assert_eq!(content[0]["type"], json!("image"));
            assert_eq!(content[0]["mimeType"], json!("image/jpeg"));
            use base64::Engine as _;
            let jpeg = base64::engine::general_purpose::STANDARD
                .decode(content[0]["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
            assert_eq!(content[1], json!({"type": "text", "text": sheet.index()}));
            assert!(result.get("structuredContent").is_none());
            assert!(result.get("isError").is_none());
        }
        // A tight response: smaller, still whole; one that fits nothing is
        // refused as too large, not cut.
        let roomy = frames_fitting(&sheet, &|_| true);
        let limit = serde_json::to_vec(&roomy).unwrap().len() / 4;
        let tight = frames_fitting(&sheet, &|result| {
            serde_json::to_vec(result).is_ok_and(|bytes| bytes.len() <= limit)
        });
        assert_eq!(tight["content"][1]["text"], json!(sheet.index()));
        assert!(serde_json::to_vec(&tight).unwrap().len() <= limit);
        let none = frames_fitting(&sheet, &|_| false);
        assert_eq!(none["isError"], json!(true));
        assert_eq!(none["structuredContent"]["code"], json!("too_large"));
    }

    /// A video's result says what it is, in the line and in structured
    /// content, beside its poster's size, and still that it was not seen.
    #[test]
    fn a_shown_videos_result_says_what_it_is() {
        let mut result = kettle_ctl::show::ShowResult::new(
            (4, true, 2),
            9,
            kettle_media::MediaKind::Video,
            (400, 225),
            &[],
        );
        result.video = Some(kettle_ctl::show::ShowVideo {
            duration_ms: 12_400,
            width: 1280,
            height: 720,
            codec: "vp8".into(),
            fps_milli: Some(25_000),
            has_audio: false,
        });
        let sent = show_sent(&result);
        let text = sent["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("(video 1280x720 VP8 0:12, no audio)"),
            "{text}"
        );
        assert!(text.contains("not seen"));
        assert_eq!(
            sent["structuredContent"]["video"],
            json!({"duration_ms": 12_400, "width": 1280, "height": 720, "codec": "vp8",
                "fps_milli": 25_000, "has_audio": false})
        );
        assert_eq!(sent["structuredContent"]["width"], json!(400));
        assert_eq!(sent["structuredContent"]["model_has_seen"], json!(false));
        let card = show_sent_card(&result, "clip.webm");
        assert!(
            card["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("below this call: clip.webm (video 1280x720 VP8 0:12, no audio)")
        );
    }

    /// A file Kettle does not draw says so: a file card, its size and why,
    /// that Kettle drew nothing, and that the model has not seen it.
    #[test]
    fn a_file_result_says_kettle_drew_nothing() {
        let result =
            kettle_ctl::show::ShowResult::file((4, true, 2), 9, 2_400_000, "unsupported_media");
        let sent = show_sent(&result);
        let text = sent["content"][0]["text"].as_str().unwrap();
        assert!(
            text.starts_with("Kettle does not draw this file;"),
            "{text}"
        );
        assert!(
            text.contains("as a file card (file 2.4 MB, a kind Kettle does not draw)"),
            "{text}"
        );
        assert!(text.contains("Kettle drew nothing") && text.contains("not seen"));
        assert_eq!(sent["structuredContent"]["kind"], json!("file"));
        assert_eq!(
            sent["structuredContent"]["file"],
            json!({"bytes": 2_400_000, "reason": "unsupported_media"})
        );
        assert_eq!(sent["structuredContent"]["model_has_seen"], json!(false));
        let card = show_sent_card(&result, "report.docx");
        let text = card["content"][0]["text"].as_str().unwrap();
        assert!(
            text.contains("as a file card: report.docx (file 2.4 MB, a kind Kettle does not draw)"),
            "{text}"
        );
        assert!(text.contains("drew nothing"));
    }

    /// A missing decoder's failure carries the install hint, which tells the
    /// model not to install anything; other failures do not.
    #[test]
    fn a_missing_decoder_says_the_user_can_install_one() {
        let missing = frames_failed(FailureCode::UnsupportedContainer);
        let text = missing["content"][0]["text"].as_str().unwrap();
        assert!(text.starts_with(FailureCode::UnsupportedContainer.model_message()));
        assert!(text.contains("ffmpeg") && text.contains("do not install software yourself"));
        let parse = frames_failed(FailureCode::RenderParse);
        assert_eq!(
            parse["content"][0]["text"],
            json!(FailureCode::RenderParse.model_message())
        );
    }
    #[test]
    fn capped_command_results_preserve_status_and_json() {
        for output in [
            "x".repeat(MAX_TOOL_TEXT_BYTES),
            "\n\"é".repeat(MAX_TOOL_TEXT_BYTES / 4),
        ] {
            let command = json!({"exit_code": 17, "output": output,
                "output_truncated": false, "pane": 42, "timed_out": false});
            let fits = |result: &Value| crate::mcp::response_fits(&json!(1), false, result);
            let result = ctl_result("run_command", &command, &fits);
            assert_ne!(result["isError"], true, "{result}");
            assert!(fits(&result));
            let text = result["content"][0]["text"].as_str().unwrap();
            assert!(text.len() <= MAX_TOOL_TEXT_BYTES);
            let delivered: Value = serde_json::from_str(text).unwrap();
            assert_eq!(delivered["exit_code"], 17);
            assert_eq!(delivered["pane"], 42);
            assert_eq!(delivered["timed_out"], false);
            assert_eq!(delivered["output_truncated"], true);
            let shortened = delivered["output"].as_str().unwrap();
            assert!(!shortened.is_empty());
            assert!(output.starts_with(shortened));
            assert!(shortened.len() < output.len());
        }
    }

    #[test]
    fn small_command_results_are_unchanged_and_transport_caps_trim_only_output() {
        let command = json!({"exit_code": 3, "output": "hello", "output_truncated": true});
        let response = ctl_result("run_command", &command, &|_| true);
        let delivered: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(delivered, command);

        let command =
            json!({"exit_code": 0, "output": "x".repeat(5000), "output_truncated": false});
        let fits = |response: &Value| serde_json::to_vec(response).unwrap().len() <= 1024;
        let response = ctl_result("run_command", &command, &fits);
        assert!(fits(&response));
        let delivered: Value =
            serde_json::from_str(response["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(delivered["exit_code"], 0);
        assert_eq!(delivered["output_truncated"], true);
        assert!(!delivered["output"].as_str().unwrap().is_empty());
    }

    #[test]
    fn control_pages_remain_complete_json() {
        let cell = json!({"text":"x", "column":1, "line":0,
            "foreground":[255,255,255], "background":[0,0,0],
            "attributes":{"bold":false,"italic":false,"underline":false,"inverse":false,"hidden":false,"strikeout":false}});
        let page = json!({"cells":vec![cell;2048], "next_cursor":"next-page"});
        assert!(serde_json::to_string_pretty(&page).unwrap().len() > MAX_TOOL_TEXT_BYTES);
        let result = ctl_result("read_cells", &page, &|result| {
            crate::mcp::response_fits(&json!(1), false, result)
        });
        let text = result["content"][0]["text"].as_str().unwrap();
        let delivered: Value =
            serde_json::from_str(text).expect("control pages must remain complete JSON");
        assert_eq!(delivered["cells"].as_array().unwrap().len(), 2048);
        assert_eq!(delivered["next_cursor"], "next-page");
    }

    #[test]
    fn integral_json_number_spellings_are_accepted_and_forwarded() {
        for spelling in ["80.0", "8e1"] {
            let value: Value = serde_json::from_str(spelling).unwrap();
            let mut args = json!({"pane":value, "limit":value});
            assert!(
                validate_tool_arguments("kettle_read_cells", &args).is_ok(),
                "schema integers must accept {spelling}"
            );
            normalize_integer_arguments("kettle_read_cells", &mut args);
            assert_eq!(
                forwarded_ctl_arguments("kettle_read_cells", &args),
                json!({"pane":80,"limit":80})
            );
        }
        for value in [json!(-1), json!(1.5), json!(18446744073709551616.0)] {
            assert!(validate_tool_arguments("kettle_read_cells", &json!({"pane":value})).is_err());
        }
        let mut mouse = json!({"wheel_lines":-2e0});
        normalize_integer_arguments("kettle_send_mouse", &mut mouse);
        assert_eq!(mouse["wheel_lines"].as_i64(), Some(-2));
        let mut run = json!({"cols":80.0,"rows":3e1});
        normalize_integer_arguments("kettle_run", &mut run);
        assert_eq!(run, json!({"cols":80,"rows":30}));
    }
}
