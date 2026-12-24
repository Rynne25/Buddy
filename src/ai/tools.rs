use serde_json::{Value, json};

pub(super) const PS_CMDLETS: &[&str] = &[
    "get_child_item",
    "get_content",
    "get_item",
    "test_path",
    "get_process",
    "get_service",
    "get_net_ip_address",
    "test_net_connection",
    "get_computer_info",
    "get_date",
    "get_clipboard",
    "set_clipboard",
    "get_volume",
    "set_volume",
    "select_string",
];

/// Returns Gemini `functionDeclarations` array for the closed `DesktopAction` schema
/// (including the typed read-only/utility `PsCmdlet` whitelist).
pub fn desktop_tool_declarations() -> Value {
    json!([
        {
            "name": "click",
            "description": "Click at normalized [0..1000] screen coordinates (0,0 = top-left, 1000,1000 = bottom-right of primary display).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "x": { "type": "INTEGER", "description": "Normalized X coordinate in [0..1000]." },
                    "y": { "type": "INTEGER", "description": "Normalized Y coordinate in [0..1000]." },
                    "button": { "type": "STRING", "enum": ["left", "right", "middle"] },
                    "target_name": { "type": "STRING" }
                },
                "required": ["x", "y"]
            }
        },
        {
            "name": "double_click",
            "description": "Double-click at normalized [0..1000] screen coordinates (0,0 = top-left, 1000,1000 = bottom-right of primary display).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "x": { "type": "INTEGER", "description": "Normalized X coordinate in [0..1000]." },
                    "y": { "type": "INTEGER", "description": "Normalized Y coordinate in [0..1000]." },
                    "target_name": { "type": "STRING" }
                },
                "required": ["x", "y"]
            }
        },
        {
            "name": "scroll",
            "description": "Scroll horizontally/vertically, optionally at normalized [0..1000] coordinates.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "x": { "type": "INTEGER", "description": "Optional normalized X coordinate in [0..1000]." },
                    "y": { "type": "INTEGER", "description": "Optional normalized Y coordinate in [0..1000]." },
                    "dx": { "type": "INTEGER" },
                    "dy": { "type": "INTEGER" }
                },
                "required": ["dx", "dy"]
            }
        },
        {
            "name": "move",
            "description": "Move pointer to normalized [0..1000] screen coordinates (0,0 = top-left, 1000,1000 = bottom-right).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "x": { "type": "INTEGER", "description": "Normalized X coordinate in [0..1000]." },
                    "y": { "type": "INTEGER", "description": "Normalized Y coordinate in [0..1000]." }
                },
                "required": ["x", "y"]
            }
        },
        {
            "name": "type",
            "description": "Type literal text into the focused element.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "text": { "type": "STRING" }
                },
                "required": ["text"]
            }
        },
        {
            "name": "key_press",
            "description": "Press a key or chord sequence (e.g. [\"Ctrl\", \"S\"]).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "keys": {
                        "type": "ARRAY",
                        "items": { "type": "STRING" }
                    }
                },
                "required": ["keys"]
            }
        },
        {
            "name": "hold_key",
            "description": "Hold down a single key until released.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "key": { "type": "STRING" }
                },
                "required": ["key"]
            }
        },
        {
            "name": "release_key",
            "description": "Release a previously held key.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "key": { "type": "STRING" }
                },
                "required": ["key"]
            }
        },
        {
            "name": "release_all",
            "description": "Release all currently held keys.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        },
        {
            "name": "open_app",
            "description": "Open an installed Windows application by name (prefer over taskbar clicks).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "name": { "type": "STRING" }
                },
                "required": ["name"]
            }
        },
        {
            "name": "open_url",
            "description": "Open an http/https URL in the default browser (prefer over clicking browser bars or taskbar icons).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "url": { "type": "STRING" }
                },
                "required": ["url"]
            }
        },
        {
            "name": "focus_window",
            "description": "Bring a window matching title or app name to the foreground (prefer over taskbar clicks).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "title_or_app": { "type": "STRING" }
                },
                "required": ["title_or_app"]
            }
        },
        {
            "name": "wait",
            "description": "Pause execution for the given milliseconds.",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "ms": { "type": "INTEGER" }
                },
                "required": ["ms"]
            }
        },
        {
            "name": "screenshot",
            "description": "Request a fresh desktop screenshot.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        },
        {
            "name": "mark",
            "description": "Highlight a rectangular screen region in normalized [0..1000] coordinates with a label (visual only).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "x": { "type": "INTEGER", "description": "Normalized left X in [0..1000]." },
                    "y": { "type": "INTEGER", "description": "Normalized top Y in [0..1000]." },
                    "w": { "type": "INTEGER", "description": "Normalized width in [0..1000]." },
                    "h": { "type": "INTEGER", "description": "Normalized height in [0..1000]." },
                    "label": { "type": "STRING" }
                },
                "required": ["x", "y", "w", "h", "label"]
            }
        },
        {
            "name": "run_ps_cmdlet",
            "description": "Run a whitelisted read-only or utility PowerShell cmdlet (no arbitrary scripts).",
            "parameters": {
                "type": "OBJECT",
                "properties": {
                    "cmdlet": { "type": "STRING", "enum": PS_CMDLETS },
                    "path": { "type": "STRING" },
                    "tail": { "type": "INTEGER" },
                    "name": { "type": "STRING" },
                    "host": { "type": "STRING" },
                    "port": { "type": "INTEGER" },
                    "text": { "type": "STRING" },
                    "level_pct": { "type": "INTEGER" },
                    "pattern": { "type": "STRING" }
                },
                "required": ["cmdlet"]
            }
        },
        {
            "name": "stop",
            "description": "Finish or abort the current desktop task.",
            "parameters": {
                "type": "OBJECT",
                "properties": {}
            }
        }
    ])
}
