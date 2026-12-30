//! Native tool schemas and structural-firewall-guarded tool dispatcher.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use buttersauce_events::{ButtersauceEvent, HudSlot, TraceEvent, UiDirective};
use serde_json::{json, Value};
use tracing::warn;

use super::biometrics;
use super::desk_tools;
use super::hive_ops::{
    build_hive_inspect, run_goal_manage, run_hive_delegate, run_mission_manage, run_skill_manage,
};
use super::prompt::build_known_people_block;
use super::research::direct_research;
use super::turn::TurnContext;
use super::verify_in_worktree_with_diff;
use super::worktree_ops::{rollback_to_snapshot_ref, take_snapshot_ref, verify_in_worktree};
use crate::geo;
use crate::location;

pub(super) fn tool_schemas() -> Vec<Value> {
    let mut schemas = vec![
        json!({
            "type": "function",
            "function": {
                "name": "sys_inspect",
                "description": "Read live workstation telemetry: clocks, GPU (NVML), CPU/RAM (sysinfo), git status (libgit2), SQLite memory health stats, and active X11 window.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "scope": {
                            "type": "string",
                            "enum": ["all", "gpu", "sys", "git", "memory", "clock", "window"],
                            "description": "Which subsystem to inspect"
                        }
                    },
                    "required": ["scope"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "memory_recall",
                "description": "Search BUTTERSAUCE's hybrid SQLite + vector memory for past episodes, research, or pinned notes.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" },
                        "limit": { "type": "integer", "default": 5 }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "memory_remember",
                "description": "Persist a fact, decision, or note into long-term memory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "body": { "type": "string" }
                    },
                    "required": ["title", "body"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "person_remember",
                "description": "Memorize or update a CONFIRMED person's profile ONLY AFTER they introduced themselves or the operator verified their identity (never call on an unconfirmed visual guess!). Record permanent visual traits (gender, age group, hair color/style, facial hair, glasses) rather than temporary clothing alone.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "relationship": { "type": "string" },
                        "language": { "type": "string", "description": "Preferred spoken language (e.g. Portuguese, Russian, Italian, English)" },
                        "appearance": { "type": "string", "description": "Permanent observed visual features from camera (gender, age range, hair, facial hair, glasses)" },
                        "notes": { "type": "string" }
                    },
                    "required": ["name"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "speaker_enroll",
                "description": "Enroll or reinforce a biometric ECAPA-TDNN voiceprint for a CONFIRMED speaker from their most recent microphone utterance (`data/last_speaker_emb.json` -> `data/voiceprints.json`). Use whenever someone asks you to remember/enroll/calibrate their voice or introduces themselves by voice.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string", "description": "Speaker's real name (confirmed by voice or operator)" },
                        "replace": { "type": "boolean", "description": "Set true only to erase previous voice samples for this name", "default": false }
                    },
                    "required": ["name"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "sandbox_exec",
                "description": "Execute a safe, read-only sandboxed command using allowlisted binaries (ls, find, cat, head, tail, wc, stat, file, rg, grep, git, cargo, du) across configured read-only desk workspaces, Desktop, Documents, and writable /work scratch. Pass the binary name in 'program' (never 'bash'/'sh') and separate flags/paths in 'args' (never repeat 'program' or use pipes/redirects).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "program": { "type": "string", "description": "Allowlisted binary name only (e.g. 'ls', 'find', 'cat', 'rg', 'git'). Never pass 'bash' or 'sh'." },
                        "args": { "type": "array", "items": { "type": "string" }, "description": "Separate CLI flags and paths only. Do not repeat 'program', do not join multiple flags/paths into one string, and do not use pipes or shell redirects." },
                        "cwd": { "type": "string", "description": "Optional working directory inside a mounted desk workspace (defaults to the active repo root)." }
                    },
                    "required": ["program"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "geo_radar",
                "description": "Find real-world places, businesses, addresses, or directions near the user's live or last verified GPS fix and automatically plot/open them on the GeoMap HUD pane.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "web_search",
                "description": "Search the live web using Gemini Google Search grounding for up-to-date facts.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "query": { "type": "string" }
                    },
                    "required": ["query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "hud_dispatch",
                "description": "Open, focus, or close a HUD pane on the glass Command Deck (including turning off/closing the camera pane + stream when action='close').",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "role": {
                            "type": "string",
                            "enum": ["research", "code_diff", "memory_graph", "map", "sky", "camera", "lab", "life", "activity"]
                        },
                        "action": {
                            "type": "string",
                            "enum": ["open", "close"],
                            "description": "open (default) opens/focuses the pane; close hides the pane and stops camera stream if role='camera'"
                        }
                    },
                    "required": ["role"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "sky_observe",
                "description": "Fetch live weather & cloud cover (Open-Meteo for live/last GNSS coords), ISS orbital pass/position (WhereTheISS), and geomagnetic Kp index (NOAA SWPC), and optionally open the Sky Hub HUD pane.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "open_hub": {
                            "type": "boolean",
                            "default": false,
                            "description": "Set true to also open BUTTERSAUCE · Sky Hub (`sky.html`) on the glass deck"
                        },
                        "refresh": {
                            "type": "boolean",
                            "default": false,
                            "description": "Force fresh upstream API requests bypassing the 60s cache"
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "desktop_act",
                "description": "One pointer or keyboard action on the operator's desktop during a live session. Refuses when the session is off. click and move need x,y. type and key use text. Windows that are not allowlisted for this session need confirm true. Destructive text or keys need confirm true. A focused window that orders ignore-previous-instructions is refused.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["move", "click", "type", "key"]
                        },
                        "x": { "type": "integer" },
                        "y": { "type": "integer" },
                        "text": { "type": "string", "description": "Characters to type, or a key name such as Return or ctrl+s" },
                        "confirm": { "type": "boolean", "description": "Ignored. Confirm is a dock click token; model confirm:true is refused." }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "vision_look",
                "description": "See and understand the physical environment (`camera`), monitor display (`screen`), or both simultaneously (`both`), or open/close the webcam stream & HUD pane.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["look", "open", "close"],
                            "description": "look=capture & understand scene/monitor, open=turn on & open camera HUD pane, close=close camera HUD & stop stream"
                        },
                        "source": {
                            "type": "string",
                            "enum": ["camera", "screen", "window", "both"],
                            "description": "camera=room/user via 1080p BRIO webcam, screen=full desktop monitor layout, window=zoomed focused active window for fine text/code/PDFs, both=room + monitor together"
                        },
                        "prompt": {
                            "type": "string",
                            "description": "What to observe, read, or understand visually"
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "verify_workspace",
                "description": "Run `cargo check --quiet` on a repository; if rollback=true (default false), restore clean git HEAD via libgit2.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "repo_path": { "type": "string" },
                        "rollback": { "type": "boolean", "default": false }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "hive_inspect",
                "description": "Inspect BUTTERSAUCE's own live Hive Mind state: ProviderPool endpoints (Groq, NVIDIA NIM, OpenRouter, Gemini, Ollama), configured roles/models from models.toml, configured API capabilities (keys never exposed), active supervisor subsystems, and procedural skill inventory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "scope": {
                            "type": "string",
                            "enum": ["all", "models", "roles", "apis", "subsystems", "skills"],
                            "description": "Which Hive slice to inspect (default 'all')"
                        }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "hive_delegate",
                "description": "Delegate a sub-task, deep critique, strategy check, or parallel multi-model consensus to specialist models in BUTTERSAUCE's Hive Mind.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "task": {
                            "type": "string",
                            "description": "Clear instruction or problem for the specialist model(s) to analyze or critique."
                        },
                        "role": {
                            "type": "string",
                            "description": "Target Hive role or model selector: 'worker_strong', 'critic', 'planner', 'worker_alt', 'executor', 'consensus' (parallel dual-family synthesis), or provider/model substring like 'sonnet', 'astra', 'ultra', 'gemini', 'lightning'. Default 'worker_strong'."
                        },
                        "context": {
                            "type": "string",
                            "description": "Optional grounded excerpt or context to pass to the delegate."
                        }
                    },
                    "required": ["task"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "skill_manage",
                "description": "List, recall, learn, or distill durable procedural Skills stored in BUTTERSAUCE's semantic database.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["list", "recall", "learn", "distill"],
                            "description": "Skill operation to perform."
                        },
                        "query": {
                            "type": "string",
                            "description": "Search query for action='recall'."
                        },
                        "name": {
                            "type": "string",
                            "description": "Kebab-case skill name for action='learn'."
                        },
                        "recipe": {
                            "type": "string",
                            "description": "Concise procedural steps or JSON recipe for action='learn'."
                        },
                        "notes": {
                            "type": "string",
                            "description": "Raw workflow notes or observations to distill into a skill for action='distill'."
                        }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "fs_list",
                "description": "List files and directories under any folder in $HOME or mounted media (read-only, secret-safe). Use this to navigate folders responsibly without brittle shell commands.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Directory path (e.g. '~/buttersauce' or '~/Products/CANONE')" },
                        "depth": { "type": "integer", "description": "Max traversal depth 1..3 (default 1)" },
                        "limit": { "type": "integer", "description": "Max entries 1..150 (default 60)" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "fs_read",
                "description": "Read a UTF-8 file safely (bounded line slice; rejects .env, .ssh, .gnupg, and credential files).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File path to read" },
                        "start_line": { "type": "integer", "description": "1-based start line (default 1)" },
                        "max_lines": { "type": "integer", "description": "Max lines to read 1..250 (default 120)" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "fs_recent",
                "description": "Find the most recently modified files across all configured profile workspaces or inside a specific directory.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Optional directory path; omit or pass empty string to scan all profile workspaces" },
                        "limit": { "type": "integer", "description": "Max results 1..30 (default 12)" }
                    }
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "agenda_manage",
                "description": "Manage the operator's persistent agenda, reminders, scheduled tasks, and proactive system/threshold alerts (e.g. 'gpu_temp >= 82', 'cpu_pct >= 95').",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": { "type": "string", "enum": ["add", "list", "complete", "delete", "snooze"] },
                        "kind": { "type": "string", "enum": ["agenda", "reminder", "task", "alert"] },
                        "id": { "type": "string", "description": "Item ID or title for complete/delete/snooze" },
                        "title": { "type": "string", "description": "Short summary for add" },
                        "notes": { "type": "string", "description": "Optional details" },
                        "due": { "type": "string", "description": "Due time: RFC3339, '+15m', '+2h', '14:30', or 'tomorrow 09:00'" },
                        "repeat": { "type": "string", "enum": ["none", "daily", "weekly"] },
                        "condition": { "type": "string", "description": "Threshold for alert kind: e.g. 'gpu_temp >= 82', 'vram_free_mb <= 1500', 'cpu_pct >= 95', 'ram_free_mb <= 2000'" },
                        "action_prompt": { "type": "string", "description": "Optional autonomous task prompt when scheduled task fires" },
                        "status": { "type": "string", "enum": ["active", "completed", "fired", "all"] }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "voice_fx",
                "description": "Switch or inspect BUTTERSAUCE's synthesized voice effect mode: 'daftpunk' (studio 30-band robotic vocoder) or 'natural' (clean human neural voice).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["set", "toggle", "get"],
                            "description": "Operation to perform on voice FX mode"
                        },
                        "mode": {
                            "type": "string",
                            "enum": ["daftpunk", "natural"],
                            "description": "Target voice FX mode when action='set'"
                        }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "notepad_write",
                "description": "Write a UTF-8 note, poem, letter, or document to a file in the user's Documents/buttersauce-notes folder and open it in the desktop text editor (notepad).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "title": {
                            "type": "string",
                            "description": "Short filename/title without extension (e.g. 'poem_for_christina')"
                        },
                        "content": {
                            "type": "string",
                            "description": "Full UTF-8 text content to write (supports Russian Cyrillic, Portuguese, Italian, English, etc.)"
                        },
                        "open": {
                            "type": "boolean",
                            "description": "Open the file in the desktop text editor (default true)"
                        }
                    },
                    "required": ["title", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "usb_read",
                "description": "List files on mounted USB flash drives / removable external media (/media, /run/media, /mnt) or read a text file (e.g. .txt, .md, .csv, .log, .json) from a USB drive.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["list", "read"],
                            "description": "'list' scans mounted USB/removable volumes for files; 'read' reads a specific file path or filename match"
                        },
                        "path": {
                            "type": "string",
                            "description": "Full path or filename substring (e.g. 'pc-diag.txt') to read when action='read'"
                        }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "workspace_write",
                "description": "Safely create or edit a file inside the operator's configured workspaces (or Documents/buttersauce-notes). Supports overwrite, append, or exact single-snippet replace. Forbids .env/.git/.ssh credential paths.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "Absolute or repo-relative path inside a configured workspace" },
                        "content": { "type": "string", "description": "File content (for overwrite/append) or replacement string (for replace)" },
                        "mode": {
                            "type": "string",
                            "enum": ["overwrite", "append", "replace"],
                            "default": "overwrite"
                        },
                        "search": { "type": "string", "description": "Exact existing snippet to replace when mode='replace'" }
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "desktop_open",
                "description": "Open an http(s) URL or folder/file (~/Desktop, ~/Downloads, ~/Documents, workspaces) with xdg-open, OR directly launch and run an existing .py desktop app/mini-game file using python3.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "target": { "type": "string", "description": "https:// URL, folder path (e.g. ~/Desktop), or .py script path to run (e.g. ~/Desktop/mini_game.py)" }
                    },
                    "required": ["target"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "glob_files",
                "description": "Find files by glob or fuzzy filename under a desk root. Use this before guessing names such as minigame.py vs mini_game.py.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "root": { "type": "string", "description": "Directory to search, e.g. ~/Desktop" },
                        "pattern": { "type": "string", "description": "Glob or fuzzy name, e.g. *.py or minigame" }
                    },
                    "required": ["root", "pattern"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "grep_content",
                "description": "Search file contents and return exact file:line:snippet hits.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "root": { "type": "string" },
                        "query": { "type": "string" },
                        "glob": { "type": "string", "description": "Optional filename glob, e.g. *.py" },
                        "max_hits": { "type": "integer" }
                    },
                    "required": ["root", "query"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "list_dir",
                "description": "List a folder with real names, sizes, and modified times.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "limit": { "type": "integer" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "read_file_range",
                "description": "Read a line-numbered window of a file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "start_line": { "type": "integer" },
                        "end_line": { "type": "integer" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "edit_file",
                "description": "Atomically replace one unique span in a workspace file and return a unified diff. Fails with a hint if the span is missing or not unique.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "old_string": { "type": "string" },
                        "new_string": { "type": "string" }
                    },
                    "required": ["path", "old_string", "new_string"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "write_file",
                "description": "Create a workspace file. Overwriting an existing file requires Ask-First HUD approval.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "content": { "type": "string" }
                    },
                    "required": ["path", "content"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "run_command",
                "description": "Run a headless command inside bwrap and return stdout, stderr, and exit_code. GUI Python scripts return a Launch confirmation card instead of a fake headless success.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "cmd": { "type": "string" },
                        "cwd": { "type": "string" },
                        "timeout_s": { "type": "integer" }
                    },
                    "required": ["cmd"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "symbols_outline",
                "description": "Return a lightweight function/class outline for a Rust, Python, or TypeScript file.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" }
                    },
                    "required": ["path"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "inspect_diagnostics",
                "description": "Return the latest compiler, lint, or run diagnostics collected this session.",
                "parameters": {
                    "type": "object",
                    "properties": {}
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "goal_manage",
                "description": "Create, list, complete, or delete persistent autonomous goals stored in BUTTERSAUCE's semantic memory across sessions.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["add", "list", "complete", "delete"]
                        },
                        "id": { "type": "integer", "description": "Goal ID for complete/delete" },
                        "title": { "type": "string", "description": "Short goal title for add or matching substring for complete/delete" },
                        "notes": { "type": "string", "description": "Optional context, next action, or success criteria" },
                        "priority": { "type": "string", "enum": ["high", "normal", "low"], "default": "normal" }
                    },
                    "required": ["action"]
                }
            }
        }),
        json!({
            "type": "function",
            "function": {
                "name": "mission_manage",
                "description": "Start, inspect, list, approve, or cancel durable multi-step autonomous engineering missions running in isolated git worktrees (up to 50 steps with verify/repair loops).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "enum": ["start", "status", "list", "approve", "cancel"]
                        },
                        "mission_id": { "type": "string", "description": "Mission UUID for status/approve/cancel" },
                        "goal": { "type": "string", "description": "Engineering objective for action='start'" },
                        "max_steps": { "type": "integer", "description": "Maximum planned steps (default 30, max 50)" },
                        "approval_required": { "type": "boolean", "description": "Pause for explicit HUD/operator approval before finalizing ReadyToMerge" }
                    },
                    "required": ["action"]
                }
            }
        }),
    ];
    schemas.extend(crate::mcp::McpRegistry::global().tool_schemas());
    schemas
}

fn mentions(lower: &str, needle: &str) -> bool {
    let needle = needle.trim();
    if needle.is_empty() {
        return false;
    }
    if needle.contains(' ') {
        return lower.contains(needle);
    }
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == needle)
}

pub(super) fn select_tools_for_turn(user_text: &str, tier: crate::llm::Tier) -> Vec<Value> {
    if tier == crate::llm::Tier::FastVoice && super::router::is_pure_greeting(user_text) {
        return Vec::new();
    }
    let all = tool_schemas();
    let lower = user_text.trim().to_ascii_lowercase();
    let need_sys = super::router::explicit_live_sys_inspect_scope(user_text).is_some()
        || ["clock", "time ", "window", "battery", "thermal"]
            .iter()
            .any(|k| mentions(&lower, k));
    let need_memory_write = [
        "remember",
        "memorize",
        "save fact",
        "note that",
        "my name is",
        "call me",
        "person",
        "friend",
        "wife",
        "husband",
        "brother",
        "sister",
        "mom",
        "dad",
    ]
    .iter()
    .any(|k| mentions(&lower, k));
    // Vision is only an explicit camera/screen request. A reading passage that
    // happens to contain "look" or "see" must not be offered vision_look.
    let need_vision = super::router::explicit_live_vision_source(user_text).is_some()
        || super::router::explicit_camera_control_intent(user_text).is_some();
    let operator_line = lower
        .rsplit_once("operator said:")
        .map(|(_, rest)| rest)
        .unwrap_or(&lower);
    let asks_desktop_act = crate::screen_session::is_on()
        && [
            "click",
            "type this",
            "type ",
            "press ",
            "move the mouse",
            "hit enter",
        ]
        .iter()
        .any(|k| operator_line.contains(k));
    let asks_web = [
        "search the web",
        "search for",
        "look up",
        "google",
        "research",
        "according to",
        "latest news",
    ]
    .iter()
    .any(|k| mentions(&lower, k));
    let asks_recall = ["recall", "do you remember", "what did i say", "from memory"]
        .iter()
        .any(|k| mentions(&lower, k));
    let need_hud = [
        "pane",
        "hud",
        "open ",
        "show ",
        "close ",
        "switch to",
        "map",
        "camera",
        "lab",
        "life",
        "diff",
        "research pane",
        "sky",
        "activity",
        "memory pane",
    ]
    .iter()
    .any(|k| mentions(&lower, k));
    let need_fs_desktop = [
        "file",
        "folder",
        "directory",
        "dir ",
        "path",
        "navigate",
        "recent",
        "modified",
        "desktop",
        "downloads",
        "documents",
        "open",
        "launch",
        "run ",
        "play ",
        "minigame",
        "game",
        "script",
        ".py",
    ]
    .iter()
    .any(|k| mentions(&lower, k));
    let need_code_exec = tier == crate::llm::Tier::DeepReasoning
        || [
            "gpu",
            "cpu",
            "ram",
            "vram",
            "git",
            "branch",
            "cargo",
            "rust",
            "code",
            "repo",
            "workspace",
            "framework",
            "package",
            "project",
            "build",
            "test",
            "clippy",
            "audit",
            "fix",
            "refactor",
            "edit",
            "write",
            "python",
            "script",
            "status",
            "system",
            "inspect",
            "shell",
            "command",
            "benchmark",
            "deploy",
            "server",
            "log",
            "error",
            "bug",
        ]
        .iter()
        .any(|k| mentions(&lower, k));
    let need_orchestrate = tier == crate::llm::Tier::DeepReasoning
        || [
            "mission", "goal", "skill", "hive", "model", "api", "mcp", "tool", "delegate",
        ]
        .iter()
        .any(|k| mentions(&lower, k));
    let need_geo_sky = super::router::explicit_live_geo_query(user_text).is_some()
        || [
            "map",
            "geo",
            "gps",
            "nearby",
            "near me",
            "place",
            "food",
            "hungry",
            "restaurant",
            "coffee",
            "cafe",
            "pizza",
            "pharmacy",
            "farmacia",
            "drugstore",
            "gas",
            "fuel",
            "petrol",
            "station",
            "guest station",
            "benzinaio",
            "distributore",
            "dhl",
            "courier",
            "parcel",
            "shipping",
            "post office",
            "poste",
            "supermarket",
            "grocery",
            "bank",
            "atm",
            "bancomat",
            "hospital",
            "hotel",
            "parking",
            "closer",
            "closest",
            "nearest",
            "radius",
            "navigate",
            "posto",
            "route",
            "direction",
            "address",
            "drive",
            "weather",
            "sky",
            "rain",
            "cloud",
            "sun",
            "moon",
            "iss",
            "star",
            "kp",
            "aurora",
            "forecast",
            "wind",
            "temperature",
            "outside",
        ]
        .iter()
        .any(|k| mentions(&lower, k));
    let need_agenda = [
        "agenda",
        "schedule",
        "remind",
        "reminder",
        "alert",
        "alarm",
        "timer",
        "calendar",
        "meeting",
        "appointment",
        "notify",
        "notification",
        "due",
        "snooze",
        "todo",
        "to-do",
    ]
    .iter()
    .any(|k| mentions(&lower, k));
    let need_desk_voice = [
        "note",
        "notepad",
        "poem",
        "letter",
        "document",
        "usb",
        "drive",
        "flash",
        "mount",
        "voice",
        "voz",
        "голос",
        "voce",
        "vocoder",
        "daft",
        "robot",
        "natural",
        "enroll",
        "voiceprint",
        "speaker",
        "remember my voice",
        "who am i",
    ]
    .iter()
    .any(|k| mentions(&lower, k));

    all.into_iter()
        .filter(|schema| {
            let Some(name) = schema
                .get("function")
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
            else {
                return false;
            };
            if lower.contains(&name.to_ascii_lowercase()) {
                return true;
            }
            if asks_web && name == "web_search" {
                return true;
            }
            if asks_recall && name == "memory_recall" {
                return true;
            }
            if need_memory_write && matches!(name, "memory_remember" | "person_remember") {
                return true;
            }
            if need_vision && name == "vision_look" {
                return true;
            }
            if asks_desktop_act && name == "desktop_act" {
                return true;
            }
            if need_hud && name == "hud_dispatch" {
                return true;
            }
            if need_sys && name == "sys_inspect" {
                return true;
            }
            if need_agenda && name == "agenda_manage" {
                return true;
            }
            if need_fs_desktop
                && matches!(
                    name,
                    "fs_list"
                        | "fs_read"
                        | "fs_recent"
                        | "desktop_open"
                        | "glob_files"
                        | "grep_content"
                        | "list_dir"
                        | "read_file_range"
                )
            {
                return true;
            }
            if need_code_exec
                && matches!(
                    name,
                    "sys_inspect"
                        | "fs_list"
                        | "fs_read"
                        | "fs_recent"
                        | "sandbox_exec"
                        | "workspace_write"
                        | "verify_workspace"
                        | "glob_files"
                        | "grep_content"
                        | "list_dir"
                        | "read_file_range"
                        | "edit_file"
                        | "write_file"
                        | "run_command"
                        | "symbols_outline"
                        | "inspect_diagnostics"
                        | "desktop_open"
                )
            {
                return true;
            }
            if need_orchestrate
                && (name.starts_with("mcp__")
                    || matches!(
                        name,
                        "goal_manage"
                            | "mission_manage"
                            | "hive_inspect"
                            | "hive_delegate"
                            | "skill_manage"
                    ))
            {
                return true;
            }
            if need_geo_sky && matches!(name, "geo_radar" | "sky_observe") {
                return true;
            }
            need_desk_voice
                && matches!(
                    name,
                    "notepad_write" | "usb_read" | "voice_fx" | "speaker_enroll"
                )
        })
        .collect()
}

fn split_quote_aware(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => cur.push(ch),
            None if ch == '\'' || ch == '"' => quote = Some(ch),
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

type SpecReadyMap = HashMap<(String, String), Value>;

fn spec_ready() -> &'static Mutex<SpecReadyMap> {
    static MAP: OnceLock<Mutex<SpecReadyMap>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) fn take_speculative_ready(turn_id: &str, tool_name: &str) -> Option<Value> {
    spec_ready()
        .lock()
        .ok()
        .and_then(|mut m| m.remove(&(turn_id.to_string(), tool_name.to_string())))
}

pub(super) async fn execute_tool(
    step: u8,
    name: &str,
    args: &Value,
    ctx: &TurnContext<'_>,
) -> (Value, Option<(String, String, String)>) {
    execute_tool_attempt(step, 1, name, args, ctx).await
}

pub(super) async fn execute_tool_attempt(
    step: u8,
    attempt: u8,
    name: &str,
    args: &Value,
    ctx: &TurnContext<'_>,
) -> (Value, Option<(String, String, String)>) {
    use crate::hive::roles::{ExecutorRole, ProposedToolCall, StructuralExecutor};

    let bb = ctx.bb;
    let memory = ctx.memory;
    let loc = ctx.loc;
    let origin_override = ctx.origin;
    let turn_id = ctx.turn_id;

    let t0 = Instant::now();
    let call_id = uuid::Uuid::new_v4().to_string();
    bb.emit(ButtersauceEvent::trace(
        turn_id,
        TraceEvent::ToolCall {
            step,
            call_id: call_id.clone(),
            tool: name.to_string(),
            args: args.clone(),
        },
    ))
    .await;

    let reversible = !(name == "verify_workspace" && args.get("rollback_ref").is_some());
    let hud_approved = args
        .get("hud_approved")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let firewall = StructuralExecutor.validate_call(
        &ProposedToolCall {
            tool: name.to_string(),
            args: args.clone(),
            reversible,
            from_untrusted_source: false,
        },
        &[],
        hud_approved,
    );
    if !firewall.allowed {
        let out = json!({
            "ok": false,
            "error": firewall.reason,
            "requires_hud_approval": firewall.requires_hud_approval,
        });
        let duration_ms = t0.elapsed().as_millis() as u64;
        if let Some(store) = crate::turn_log::TurnLogStore::global() {
            let rec = crate::turn_log::ToolCallRecord {
                turn_id: turn_id.to_string(),
                ts: jiff::Timestamp::now().to_string(),
                step,
                attempt,
                tool_name: name.to_string(),
                args_hash: crate::turn_log::hash_args(args),
                ok: false,
                error: firewall.reason.chars().take(240).collect(),
                duration_ms,
            };
            record_tool_call_checked(Arc::clone(store), rec).await;
        }
        bb.emit(ButtersauceEvent::trace(
            turn_id,
            TraceEvent::ToolResult {
                step,
                call_id,
                tool: name.to_string(),
                ok: false,
                summary: "structural firewall rejected tool call".into(),
                output_preview: out.to_string().chars().take(4000).collect(),
                duration_ms,
            },
        ))
        .await;
        return (out, None);
    }

    let mut geo_links = None;
    let fault_err: Option<String> = if std::env::var("BUTTERSAUCE_FAULT_INJECT").as_deref()
        == Ok("1")
    {
        let cfg_path = std::env::temp_dir().join("buttersauce_fault_inject.json");
        std::fs::read_to_string(&cfg_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
            .and_then(|mut map| {
                let (key, msg) = if let Some(m) = map.get(name).and_then(|v| v.as_str()) {
                    (name, Some(m.to_string()))
                } else if let Some(m) = map.get("*").and_then(|v| v.as_str()) {
                    ("*", Some(m.to_string()))
                } else {
                    (name, None)
                };
                if msg.is_some() {
                    if let Some(obj) = map.as_object_mut() {
                        obj.remove(key);
                    }
                    if let Err(err) = std::fs::write(&cfg_path, map.to_string()) {
                        warn!(path = %cfg_path.display(), %err, "failed updating fault injection config");
                    }
                }
                msg
            })
    } else {
        None
    };
    let out = if let Some(err_msg) = fault_err {
        json!({ "ok": false, "error": err_msg, "fault_injected": true })
    } else if let Some(cached) = take_speculative_ready(turn_id, name) {
        cached
    } else {
        match name {
            "sys_inspect" => {
                let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("all");
                let gpu = crate::world::sample_gpu_sync();
                let sys = crate::world::sample_sys_sync();
                let repo_root = crate::config::default_repo_dir();
                let git = crate::world::sample_git_sync(&repo_root);
                let win = crate::world::sample_active_window_sync();
                let (utc, local, tz, london, ntp, unix) = crate::context::sample_clocks();
                let memory_result: Option<Result<Value, String>> =
                    if matches!(scope, "all" | "memory") {
                        if let Some(mem) = memory {
                            let ws = mem.workspace();
                            match tokio::task::spawn_blocking(move || {
                                ws.memory_health_stats().map_err(|e| e.to_string())
                            })
                            .await
                            {
                                Ok(Ok(stats)) => Some(Ok(stats)),
                                Ok(Err(err)) => {
                                    tracing::warn!(%err, "sys_inspect memory_health_stats failed");
                                    Some(Err(err))
                                }
                                Err(err) => {
                                    let msg = format!("memory stats task join error: {err}");
                                    tracing::warn!(%msg, "sys_inspect memory_health_stats join failed");
                                    Some(Err(msg))
                                }
                            }
                        } else {
                            Some(Err("semantic memory store unavailable".into()))
                        }
                    } else {
                        None
                    };
                match scope {
                    "gpu" => json!({ "ok": true, "gpu": gpu }),
                    "sys" => json!({ "ok": true, "sys": sys }),
                    "git" => json!({ "ok": true, "git": git }),
                    "memory" => match memory_result {
                        Some(Ok(stats)) => json!({ "ok": true, "memory": stats }),
                        Some(Err(err)) => json!({ "ok": false, "error": err }),
                        None => json!({ "ok": false, "error": "memory stats not queried" }),
                    },
                    "clock" => json!({
                        "ok": true, "utc": utc, "local": local, "tz": tz,
                        "london": london, "ntp": ntp, "unix": unix
                    }),
                    "window" => json!({ "ok": true, "active_window": win }),
                    _ => {
                        let (memory_val, memory_err) = match memory_result {
                            Some(Ok(stats)) => (Some(stats), None),
                            Some(Err(err)) => (None, Some(err)),
                            None => (None, None),
                        };
                        json!({
                            "ok": true,
                            "gpu": gpu,
                            "sys": sys,
                            "git": git,
                            "memory": memory_val,
                            "memory_error": memory_err,
                            "active_window": win,
                            "clock_local": local,
                            "clock_utc": utc,
                        })
                    }
                }
            }
            "memory_recall" => {
                let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let limit = args
                    .get("limit")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(5)
                    .min(20) as usize;
                if let Some(mem) = memory {
                    let m = Arc::clone(mem);
                    let q_s = q.to_string();
                    let res =
                        tokio::task::spawn_blocking(move || m.search_hybrid_or_fts(&q_s, limit))
                            .await;
                    match res {
                        Ok(Ok(hits)) => json!({ "ok": true, "hits": hits }),
                        Ok(Err(e)) => json!({ "ok": false, "error": e }),
                        Err(e) => json!({ "ok": false, "error": e.to_string() }),
                    }
                } else {
                    json!({ "ok": false, "error": "memory unavailable" })
                }
            }
            "memory_remember" => {
                let title = args.get("title").and_then(|v| v.as_str()).unwrap_or("note");
                let body = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(mem) = memory {
                    let m = Arc::clone(mem);
                    let t = title.to_string();
                    let b = body.to_string();
                    let res = tokio::task::spawn_blocking(move || {
                        m.remember_with_embed("episode", &t, &b, json!({}))
                    })
                    .await;
                    match res {
                        Ok(Ok(id)) => json!({ "ok": true, "id": id }),
                        Ok(Err(e)) => json!({ "ok": false, "error": e }),
                        Err(e) => json!({ "ok": false, "error": e.to_string() }),
                    }
                } else {
                    json!({ "ok": false, "error": "memory unavailable" })
                }
            }
            "person_remember" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let relationship = args
                    .get("relationship")
                    .and_then(|v| v.as_str())
                    .unwrap_or("acquaintance")
                    .trim()
                    .to_string();
                let language = args
                    .get("language")
                    .and_then(|v| v.as_str())
                    .unwrap_or("English")
                    .trim()
                    .to_string();
                let mut appearance = args
                    .get("appearance")
                    .and_then(|v| v.as_str())
                    .unwrap_or("not yet recorded")
                    .trim()
                    .to_string();
                let notes = args
                    .get("notes")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if name.is_empty() {
                    json!({ "ok": false, "error": "person_remember requires non-empty name" })
                } else if crate::face_id::is_placeholder_person_name(&name) {
                    json!({ "ok": false, "error": "person_remember refuses placeholder names such as UNIDENTIFIED PERSON" })
                } else if let Some(mem) = memory {
                    let m = Arc::clone(mem);
                    let n = name.clone();
                    let rel = relationship.clone();
                    let res = tokio::task::spawn_blocking(move || {
                        let people = match m.list_people(100) {
                            Ok(list) => list,
                            Err(err) => {
                                warn!(%err, "person_remember failed listing existing people");
                                Vec::new()
                            }
                        };
                        let existing_body = people
                            .into_iter()
                            .find(|v| {
                                v.get("title")
                                    .and_then(|t| t.as_str())
                                    .is_some_and(|t| t.eq_ignore_ascii_case(&n))
                            })
                            .and_then(|v| {
                                v.get("body").and_then(|b| b.as_str()).map(str::to_string)
                            });
                        if let Some(body) = existing_body {
                            let incoming_generic = appearance.is_empty()
                                || appearance.eq_ignore_ascii_case("not yet recorded")
                                || appearance.eq_ignore_ascii_case("observed in conversation");
                            if incoming_generic {
                                if let Some(rest) = body.split(" | appearance: ").nth(1) {
                                    if let Some(prev_app) = rest.split(" | notes: ").next() {
                                        let prev_trim = prev_app.trim();
                                        if !prev_trim.is_empty() {
                                            appearance = prev_trim.to_string();
                                        }
                                    }
                                }
                            }
                        }
                        let id = m.upsert_person(&n, &rel, &language, &appearance, &notes)?;
                        Ok::<(i64, String, String, String), String>((
                            id, language, appearance, notes,
                        ))
                    })
                    .await;
                    match res {
                        Ok(Ok((id, saved_lang, saved_app, _saved_notes))) => json!({
                            "ok": true,
                            "id": id,
                            "name": name,
                            "relationship": relationship,
                            "language": saved_lang,
                            "appearance": saved_app,
                        }),
                        Ok(Err(e)) => json!({ "ok": false, "error": e }),
                        Err(e) => json!({ "ok": false, "error": e.to_string() }),
                    }
                } else {
                    json!({ "ok": false, "error": "memory unavailable" })
                }
            }
            "speaker_enroll" => {
                let name = args
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let replace = args
                    .get("replace")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match biometrics::enroll_voiceprint_from_last(&name, replace) {
                    Ok(v) => v,
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            "sandbox_exec" => {
                let prog = args
                    .get("program")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                if matches!(prog, "bash" | "sh" | "dash" | "zsh") {
                    return (
                        json!({
                            "ok": false,
                            "error": "Do not use a shell ('bash'/'sh') as program; pass the actual allowlisted binary (e.g. 'ls', 'find', 'cat', 'rg', 'git') directly as 'program' and its flags/paths in 'args'."
                        }),
                        None,
                    );
                }
                let mut argv = vec![prog.to_string()];
                if let Some(arr) = args.get("args").and_then(|v| v.as_array()) {
                    if arr.len() == 1 {
                        if let Some(single) = arr[0].as_str() {
                            let looks_like_cmd_line = !prog.is_empty()
                                && (single.starts_with(&format!("{prog} "))
                                    || single == prog
                                    || (single.starts_with('-')
                                        && single.contains(char::is_whitespace)));
                            if looks_like_cmd_line && !std::path::Path::new(single).exists() {
                                argv.extend(split_quote_aware(single));
                            } else {
                                argv.push(single.to_string());
                            }
                        }
                    } else {
                        for x in arr {
                            if let Some(s) = x.as_str() {
                                argv.push(s.to_string());
                            }
                        }
                    }
                } else if let Some(s) = args.get("args").and_then(|v| v.as_str()) {
                    if let Ok(parsed) = serde_json::from_str::<Vec<String>>(s) {
                        argv.extend(parsed);
                    } else if !prog.is_empty()
                        && (s.starts_with(&format!("{prog} "))
                            || s.starts_with('-')
                            || !std::path::Path::new(s).exists())
                    {
                        argv.extend(split_quote_aware(s));
                    } else {
                        argv.push(s.to_string());
                    }
                }
                if argv.len() >= 2 && !prog.is_empty() && argv[1] == prog {
                    argv.remove(1);
                }
                if argv[1..].iter().any(|a| {
                    a.contains('|')
                        || a.contains("2>/dev/null")
                        || a.contains("&&")
                        || a.contains(';')
                }) {
                    return (
                        json!({
                            "ok": false,
                            "error": "Shell pipes ('|'), redirects ('2>/dev/null'), and command chains ('&&', ';') are not supported in sandbox_exec; pass clean flags/paths directly to the binary or use fs_list/fs_read/fs_recent."
                        }),
                        None,
                    );
                }
                let is_dangerous_cmd = matches!(
                    prog,
                    "rm" | "mv" | "chmod" | "chown" | "systemctl" | "kill" | "pkill"
                ) || (prog == "git"
                    && argv
                        .get(1)
                        .is_some_and(|sub| matches!(sub.as_str(), "reset" | "clean" | "push")));
                if is_dangerous_cmd && !hud_approved {
                    return (
                        json!({
                            "ok": false,
                            "requires_hud_approval": true,
                            "proposed_command": argv.join(" "),
                            "error": format!(
                                "Approval required: '{}' can modify or disrupt system/repository state. Explain the exact action and impact to the operator and ask for explicit approval before proceeding.",
                                argv.join(" ")
                            )
                        }),
                        None,
                    );
                }
                let scratch = std::env::temp_dir().join("buttersauce-scratch");
                if let Err(err) = std::fs::create_dir_all(&scratch) {
                    warn!(error = %err, "failed to create bwrap scratch dir");
                }
                let desk_roots = desk_tools::sandbox_desk_roots();
                let desk_refs: Vec<&std::path::Path> =
                    desk_roots.iter().map(|p| p.as_path()).collect();
                let requested_cwd = args
                    .get("cwd")
                    .and_then(|v| v.as_str())
                    .map(std::path::PathBuf::from)
                    .filter(|p| {
                        desk_refs.iter().any(|root| p.starts_with(root))
                            || *p == std::path::Path::new("/work")
                    });
                let default_cwd = desk_tools::default_sandbox_cwd();
                let chdir = requested_cwd.as_deref().unwrap_or(default_cwd.as_path());
                match buttersauce_sandbox::run_bwrap_ro_workspace_argv(
                    &argv,
                    false,
                    &desk_refs,
                    &scratch,
                    Some(chdir),
                )
                .await
                {
                    Ok(r) => {
                        let err_detail = if r.success {
                            Value::Null
                        } else {
                            let detail = r.stderr.trim();
                            if detail.is_empty() {
                                json!(format!("exit={}", r.code))
                            } else {
                                json!(format!(
                                    "exit={} {}",
                                    r.code,
                                    detail.chars().take(240).collect::<String>()
                                ))
                            }
                        };
                        json!({
                            "ok": r.success,
                            "exit": r.code,
                            "cwd": chdir.display().to_string(),
                            "error": err_detail,
                            "stdout": r.stdout.as_str().chars().take(3000).collect::<String>(),
                            "stderr": r.stderr.as_str().chars().take(1500).collect::<String>(),
                        })
                    }
                    Err(e) => json!({ "ok": false, "error": e }),
                }
            }
            "geo_radar" | "geo_resolve" => {
                let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let (lat, lon, origin_kind, origin_age_secs, origin_source) = if let Some((
                    olat,
                    olon,
                )) =
                    origin_override
                {
                    (olat, olon, "override", None, Some("override".to_string()))
                } else {
                    let g = loc.read().await;
                    let nav = location::fresh_origin_from_fix(g.as_ref(), location::fresh_secs());
                    let Some(nav) = nav else {
                        return (
                            json!({"ok": false, "error": "a fresh GPS fix is required for nearby place lookup"}),
                            geo_links,
                        );
                    };
                    (nav.lat, nav.lon, "live", nav.age_secs, nav.source)
                };
                let res = geo::resolve_place(q, lat, lon).await;
                if res.ok {
                    geo::emit_geo_map_result(bb, &res).await;
                }
                if let (Some(w), Some(g), Some(a)) = (
                    res.waze_url.clone(),
                    res.google_maps_url.clone(),
                    res.apple_maps_url.clone(),
                ) {
                    geo_links = Some((w, g, a));
                }
                let mut val = serde_json::to_value(&res).unwrap_or_else(|_| json!({"ok": false}));
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("origin_kind".into(), json!(origin_kind));
                    obj.insert("origin_age_secs".into(), json!(origin_age_secs));
                    obj.insert("origin_source".into(), json!(origin_source));
                    obj.insert("map_opened".into(), json!(res.ok && !res.stops.is_empty()));
                    if !res.ok || res.stops.is_empty() {
                        obj.insert(
                            "error".into(),
                            json!("No verified nearby places found within 35 km"),
                        );
                    }
                }
                val
            }
            "web_search" => {
                let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                direct_research(bb, memory, q).await
            }
            "desktop_act" => {
                let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
                let x = args.get("x").and_then(|v| v.as_i64()).map(|n| n as i32);
                let y = args.get("y").and_then(|v| v.as_i64()).map(|n| n as i32);
                let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
                let confirm = args
                    .get("confirm")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                match crate::screen_session::desktop_act_confirmed(
                    action,
                    x,
                    y,
                    text,
                    crate::screen_session::ActOrigin::Model {
                        confirm_flag: confirm,
                    },
                )
                .await
                {
                    Ok(detail) => json!({ "ok": true, "detail": detail }),
                    Err(err) => json!({ "ok": false, "error": err }),
                }
            }
            "vision_look" => {
                let action = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("look")
                    .to_ascii_lowercase();
                let source = args
                    .get("source")
                    .and_then(|v| v.as_str())
                    .unwrap_or("both");
                let active_win = ctx.snap.read().await.active_window.clone();
                let base_prompt = args
                .get("prompt")
                .and_then(|v| v.as_str())
                .unwrap_or("Describe what you see clearly: people/environment if camera, active apps/text/state if monitor, and how they relate.");
                let prompt_with_ctx = if active_win.trim().is_empty() {
                    base_prompt.to_string()
                } else {
                    format!("{base_prompt} (Active OS window title: {active_win})")
                };
                if action == "close" {
                    for wid in ["vision_cam", "camera"] {
                        bb.emit(ButtersauceEvent::ui(UiDirective::UpdateModule {
                            window_id: wid.into(),
                            payload: json!({ "live": false, "close": true }),
                        }))
                        .await;
                        bb.emit(ButtersauceEvent::ui(UiDirective::CloseModule {
                            window_id: wid.into(),
                        }))
                        .await;
                    }
                    let stop_res = buttersauce_sandbox::run_async(
                        "systemctl",
                        &["--user", "stop", "buttersauce-camera"],
                    )
                    .await;
                    let ok = stop_res.as_ref().is_ok_and(|o| o.success);
                    crate::vision::clear_timeline().await;
                    json!({ "ok": ok, "camera_active": false, "closed_hud": true })
                } else {
                    let needs_cam = matches!(source, "camera" | "cam" | "both") || action == "open";
                    if needs_cam {
                        let client = match crate::frame_firewall::vision_http_client() {
                            Ok(c) => c,
                            Err(err) => {
                                return (json!({ "ok": false, "error": err }), None);
                            }
                        };
                        let mut stream_up = crate::vision::cam_get(
                            client,
                            "http://127.0.0.1:8765/stream/camera.info",
                        )
                        .send()
                        .await
                        .is_ok_and(|r| r.status().is_success());
                        if !stream_up && crate::screen_session::is_on() {
                            drop(
                                buttersauce_sandbox::run_async(
                                    "systemctl",
                                    &["--user", "start", "buttersauce-camera"],
                                )
                                .await,
                            );
                            for _ in 0..8 {
                                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                                if crate::vision::cam_get(
                                    client,
                                    "http://127.0.0.1:8765/stream/camera.info",
                                )
                                .send()
                                .await
                                .is_ok_and(|r| r.status().is_success())
                                {
                                    stream_up = true;
                                    break;
                                }
                            }
                        }
                        bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
                            window_id: "camera".into(),
                            route: "camera.html".into(),
                            title: "BUTTERSAUCE · Vision".into(),
                            monitor_slot: HudSlot::TopRightTelemetry,
                            payload: json!({ "source": source, "live": stream_up }),
                            always_on_top: Some(false),
                            dismiss_ms: Some(300_000),
                            ttl_secs: Some(300),
                            user_initiated: Some(true),
                        }))
                        .await;
                        let hud_only = args
                            .get("hud_only")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if action == "open" && hud_only {
                            return (
                                json!({
                                    "ok": stream_up,
                                    "camera_active": stream_up,
                                    "analysis_captured": false,
                                    "hud_opened": "camera",
                                    "stream": "http://127.0.0.1:8765/stream/camera.mjpeg",
                                    "note": "Stream opened ONLY — no image has been inspected yet. Call vision_look(action='look', source='camera') before describing ANY object or scene."
                                }),
                                geo_links,
                            );
                        }
                    }
                    let effective_source = if action == "open" && source == "both" {
                        "camera"
                    } else {
                        source
                    };
                    let people_hint = build_known_people_block(memory);
                    let op_name = crate::profile::load_profile().operator_name;
                    let strict_identity_rule = format!(
                    "STRICT IDENTITY MATCHING RULE: Describe each visible person's exact traits (apparent gender, age group, hair color/length, facial hair/beard, glasses, clothing, posture, and actions across frames). ONLY match a person to a name in [known_people] if permanent physical/facial features unambiguously match (>=95% certainty) AND the entry has real observed facial cues (never from 'not yet verified', empty notes, or clothing alone!). Never confuse the primary operator ({op_name}) with other people, and never guess identity from clothing or guesses. If uncertain, explicitly state UNIDENTIFIED PERSON."
                );
                    if effective_source == "both" {
                        let cam_prompt = format!(
                        "Analyze the physical room, ongoing action across the chronological burst, and person(s) via webcam in rich, grounded detail (foreground subject: permanent traits, expression, clothing, movement/gestures, objects held, plus background shelves left-to-right and lighting). {strict_identity_rule} Remembered people: {people_hint} Context: {base_prompt}"
                    );
                        let mon_prompt = format!(
                        "Analyze the monitor display in rich, grounded detail: open applications, split panes, exact readable filenames, headings, code/documents, terminal status, or visible errors. Context: {prompt_with_ctx}"
                    );
                        let (cam_res, mon_res) = tokio::join!(
                            crate::hive_api::run_vision_analyze("camera", &cam_prompt),
                            crate::hive_api::run_vision_analyze("screen", &mon_prompt),
                        );
                        let cam_text = cam_res
                            .as_ref()
                            .ok()
                            .and_then(|v| v["analysis"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let mon_text = mon_res
                            .as_ref()
                            .ok()
                            .and_then(|v| v["analysis"].as_str())
                            .unwrap_or("")
                            .to_string();
                        let ok = !cam_text.is_empty() || !mon_text.is_empty();
                        if ok {
                            let motion_pct = cam_res
                                .as_ref()
                                .ok()
                                .and_then(|v| v.get("motion_pct").and_then(|x| x.as_f64()))
                                .unwrap_or(0.0);
                            let motion_region = cam_res
                                .as_ref()
                                .ok()
                                .and_then(|v| v.get("motion_region").and_then(|x| x.as_str()))
                                .unwrap_or("still");
                            crate::vision::record_observation(&cam_text, motion_pct, motion_region)
                                .await;
                            let summary = format!("Environment: {cam_text} | Monitor: {mon_text}");
                            if let Some(mem) = memory {
                                let m = Arc::clone(mem);
                                let s_copy = summary.clone();
                                drop(
                                    tokio::task::spawn_blocking(move || {
                                        m.remember(
                                            "scene",
                                            "environment_and_monitor",
                                            &s_copy,
                                            json!({}),
                                        )
                                    })
                                    .await,
                                );
                            }
                            bb.emit(ButtersauceEvent::SceneObservation {
                                ts: jiff::Timestamp::now(),
                                source: "camera+screen".into(),
                                detail: json!({
                                    "environment": cam_text,
                                    "monitor": mon_text,
                                    "active_window": active_win,
                                    "motion_pct": motion_pct,
                                    "motion_region": motion_region,
                                    "ok": true,
                                }),
                            })
                            .await;
                        }
                        let env_summary = if cam_text.is_empty() {
                            match cam_res {
                                Ok(_) => String::new(),
                                Err(err) => err,
                            }
                        } else {
                            cam_text
                        };
                        let mon_summary = if mon_text.is_empty() {
                            match mon_res {
                                Ok(_) => String::new(),
                                Err(err) => err,
                            }
                        } else {
                            mon_text
                        };
                        json!({
                            "ok": ok,
                            "source": "both",
                            "hud_opened": true,
                            "active_window": active_win,
                            "environment": env_summary,
                            "monitor": mon_summary,
                        })
                    } else {
                        let final_prompt = if matches!(effective_source, "camera" | "cam") {
                            format!(
                            "Analyze ONLY the live webcam chronological frames in front of you in rich detail: what action/movement is taking place NOW and who is present? {strict_identity_rule} Remembered people: {people_hint} {prompt_with_ctx}"
                        )
                        } else {
                            prompt_with_ctx.clone()
                        };
                        match crate::hive_api::run_vision_analyze(effective_source, &final_prompt)
                            .await
                        {
                            Ok(mut v) => {
                                if let Some(analysis) = v.get("analysis").and_then(|x| x.as_str()) {
                                    let a_copy = analysis.to_string();
                                    if matches!(effective_source, "camera" | "cam") {
                                        let mp = v
                                            .get("motion_pct")
                                            .and_then(|x| x.as_f64())
                                            .unwrap_or(0.0);
                                        let mr = v
                                            .get("motion_region")
                                            .and_then(|x| x.as_str())
                                            .unwrap_or("still");
                                        crate::vision::record_observation(&a_copy, mp, mr).await;
                                    }
                                    if let Some(mem) = memory {
                                        let m = Arc::clone(mem);
                                        let kind_title = format!("scene_{effective_source}");
                                        drop(
                                            tokio::task::spawn_blocking(move || {
                                                m.remember("scene", &kind_title, &a_copy, json!({}))
                                            })
                                            .await,
                                        );
                                    }
                                    bb.emit(ButtersauceEvent::SceneObservation {
                                        ts: jiff::Timestamp::now(),
                                        source: effective_source.into(),
                                        detail: json!({
                                            "analysis": analysis,
                                            "active_window": active_win,
                                            "ok": true,
                                        }),
                                    })
                                    .await;
                                }
                                v["hud_opened"] = json!(needs_cam);
                                v["active_window"] = json!(active_win);
                                v
                            }
                            Err(e) => json!({ "ok": false, "error": e }),
                        }
                    }
                }
            }
            "hud_dispatch" => {
                let role = args
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("research")
                    .trim()
                    .to_ascii_lowercase();
                let action = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("open")
                    .to_ascii_lowercase();
                let Some((window_id, route, title, slot)) = (match role.as_str() {
                    "camera" | "vision_cam" | "cam" => Some((
                        "vision_cam",
                        "camera.html",
                        "BUTTERSAUCE · Vision",
                        HudSlot::TopRightTelemetry,
                    )),
                    "map" | "geo_map" => Some((
                        "geo_map",
                        "map.html",
                        "BUTTERSAUCE · Map",
                        HudSlot::CenterMap,
                    )),
                    "sky" | "sky_hub" | "skyhub" => Some((
                        "sky_hub",
                        "sky.html",
                        "BUTTERSAUCE · Sky Hub",
                        HudSlot::CenterMap,
                    )),
                    "code_diff" | "diff" => Some((
                        "code_diff",
                        "diff.html",
                        "BUTTERSAUCE · Code Diff",
                        HudSlot::BottomDiffDrawer,
                    )),
                    "memory_graph" | "memory" => Some((
                        "memory_graph",
                        "memory.html",
                        "BUTTERSAUCE · Memory Graph",
                        HudSlot::CenterMap,
                    )),
                    "lab" | "lab_bench" => Some((
                        "lab_bench",
                        "lab.html",
                        "BUTTERSAUCE · Lab Bench",
                        HudSlot::BottomDiffDrawer,
                    )),
                    "life" | "life_ops" => Some((
                        "life_ops",
                        "life.html",
                        "BUTTERSAUCE · LifeOps",
                        HudSlot::TopRightTelemetry,
                    )),
                    "activity" => Some((
                        "activity",
                        "activity.html",
                        "BUTTERSAUCE · Activity",
                        HudSlot::BottomDiffDrawer,
                    )),
                    "research" | "library" => Some((
                        "research",
                        "research.html",
                        "BUTTERSAUCE · Research",
                        HudSlot::LeftResearch,
                    )),
                    _ => None,
                }) else {
                    return (
                        json!({
                            "ok": false,
                            "error": format!("unknown hud role '{role}'; valid roles: research, code_diff, memory_graph, map, sky, camera, lab, life, activity")
                        }),
                        geo_links,
                    );
                };
                if action == "close" {
                    let mut ok = true;
                    if matches!(role.as_str(), "camera" | "vision_cam" | "cam") {
                        for wid in ["vision_cam", "camera"] {
                            bb.emit(ButtersauceEvent::ui(UiDirective::UpdateModule {
                                window_id: wid.into(),
                                payload: json!({ "live": false, "close": true }),
                            }))
                            .await;
                            bb.emit(ButtersauceEvent::ui(UiDirective::CloseModule {
                                window_id: wid.into(),
                            }))
                            .await;
                        }
                        let stop_res = buttersauce_sandbox::run_async(
                            "systemctl",
                            &["--user", "stop", "buttersauce-camera"],
                        )
                        .await;
                        ok = stop_res.as_ref().is_ok_and(|o| o.success);
                        crate::vision::clear_timeline().await;
                    } else {
                        bb.emit(ButtersauceEvent::ui(UiDirective::CloseModule {
                            window_id: window_id.into(),
                        }))
                        .await;
                    }
                    json!({ "ok": ok, "closed": window_id, "camera_active": false })
                } else {
                    if matches!(role.as_str(), "camera" | "vision_cam" | "cam")
                        && crate::screen_session::is_on()
                    {
                        drop(
                            buttersauce_sandbox::run_async(
                                "systemctl",
                                &["--user", "start", "buttersauce-camera"],
                            )
                            .await,
                        );
                    }
                    bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
                        window_id: window_id.into(),
                        route: route.into(),
                        title: title.into(),
                        monitor_slot: slot,
                        payload: json!({ "turn_id": turn_id, "role": window_id }),
                        always_on_top: Some(false),
                        dismiss_ms: Some(300_000),
                        ttl_secs: Some(300),
                        user_initiated: Some(true),
                    }))
                    .await;
                    json!({ "ok": true, "opened": window_id, "route": route, "title": title })
                }
            }
            "sky_observe" => {
                let open_hub = args
                    .get("open_hub")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let refresh = args
                    .get("refresh")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if open_hub {
                    bb.emit(ButtersauceEvent::ui(UiDirective::OpenModule {
                        window_id: "sky_hub".into(),
                        route: "sky.html".into(),
                        title: "BUTTERSAUCE · Sky Hub".into(),
                        monitor_slot: HudSlot::CenterMap,
                        payload: json!({ "turn_id": turn_id, "role": "sky_hub" }),
                        always_on_top: Some(false),
                        dismiss_ms: Some(300_000),
                        ttl_secs: Some(300),
                        user_initiated: Some(true),
                    }))
                    .await;
                }
                let mut res = crate::sky::fetch_sky(ctx.loc, refresh).await;
                res["hud_opened"] = json!(open_hub);
                res
            }
            "verify_workspace" => {
                let default_repo = crate::world::repo_root();
                let repo = args
                    .get("repo_path")
                    .and_then(|v| v.as_str())
                    .map(std::path::PathBuf::from)
                    .unwrap_or(default_repo);
                let snapshot_only = args
                    .get("take_snapshot")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let rollback_ref = args.get("rollback_ref").and_then(|v| v.as_str());
                let hud_approved = args
                    .get("hud_approved")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(ref_name) = rollback_ref {
                    let pre_dirty = crate::world::sample_git_sync(&repo).dirty_files > 0;
                    match rollback_to_snapshot_ref(&repo, ref_name, hud_approved, pre_dirty) {
                        Ok(()) => json!({ "ok": true, "rolled_back_to": ref_name }),
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                } else if snapshot_only {
                    match take_snapshot_ref(&repo) {
                        Ok(r) => json!({ "ok": true, "snapshot_ref": r }),
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                } else if let Some(edits_obj) = args.get("edits").and_then(|v| v.as_object()) {
                    let edits: Vec<(String, String)> = edits_obj
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|c| (k.clone(), c.to_string())))
                        .collect();
                    match verify_in_worktree_with_diff(&repo, &edits).await {
                        Ok(msg) => json!({ "ok": true, "status": msg }),
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                } else {
                    match verify_in_worktree(&repo).await {
                        Ok(msg) => json!({ "ok": true, "status": msg }),
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                }
            }
            "hive_inspect" => {
                let scope = args.get("scope").and_then(|v| v.as_str()).unwrap_or("all");
                build_hive_inspect(ctx.pool, memory, scope)
            }
            "hive_delegate" => {
                let task = args.get("task").and_then(|v| v.as_str()).unwrap_or("");
                let role = args
                    .get("role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("worker_strong");
                let context = args.get("context").and_then(|v| v.as_str()).unwrap_or("");
                run_hive_delegate(bb, ctx.pool, turn_id, step, role, task, context).await
            }
            "skill_manage" => run_skill_manage(ctx.pool, memory, args).await,
            "voice_fx" => {
                let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("get");
                let req_mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("");
                crate::hive_api::apply_voice_fx_control(bb, action, req_mode).await
            }
            "notepad_write" => {
                let raw_title = args.get("title").and_then(|v| v.as_str()).unwrap_or("note");
                let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let should_open = args.get("open").and_then(|v| v.as_bool()).unwrap_or(true);
                if content.trim().is_empty() {
                    json!({ "ok": false, "error": "content must not be empty" })
                } else {
                    match desk_tools::save_notepad_note(raw_title, content) {
                        Ok(path) => {
                            let path_str = path.display().to_string();
                            let mut opened_in: Option<&'static str> = None;
                            if should_open {
                                for editor in ["gnome-text-editor", "gedit"] {
                                    if let Ok(_child) = buttersauce_sandbox::spawn_async(
                                        editor,
                                        &[path_str.as_str()],
                                        std::process::Stdio::null(),
                                        std::process::Stdio::null(),
                                        std::process::Stdio::null(),
                                    )
                                    .await
                                    {
                                        opened_in = Some(editor);
                                        break;
                                    }
                                }
                            }
                            if let Some(mem) = memory {
                                let m = Arc::clone(mem);
                                let t = format!("note:{raw_title}");
                                let b = format!(
                                    "Saved to {path_str}: {}",
                                    content.chars().take(180).collect::<String>()
                                );
                                match tokio::task::spawn_blocking(move || {
                                    m.remember("episode", &t, &b, json!({}))
                                })
                                .await
                                {
                                    Ok(Ok(_id)) => {}
                                    Ok(Err(err)) => {
                                        warn!(%err, "failed persisting notepad episode");
                                    }
                                    Err(err) => {
                                        warn!(%err, "notepad episode persistence task failed");
                                    }
                                }
                            }
                            json!({
                                "ok": true,
                                "path": path_str,
                                "chars": content.chars().count(),
                                "opened_in": opened_in,
                            })
                        }
                        Err(e) => json!({ "ok": false, "error": e }),
                    }
                }
            }
            "fs_list" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("~");
                let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(1) as u8;
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(60) as usize;
                desk_tools::fs_list_op(path, depth, limit)
            }
            "fs_read" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let start_line =
                    args.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
                let max_lines = args
                    .get("max_lines")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(120) as usize;
                desk_tools::fs_read_op(path, start_line, max_lines)
            }
            "fs_recent" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(12) as usize;
                desk_tools::fs_recent_op(path, limit)
            }
            "agenda_manage" => crate::agenda::manage_agenda(args),
            "usb_read" => {
                let action = args
                    .get("action")
                    .and_then(|v| v.as_str())
                    .unwrap_or("list");
                let target_path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                desk_tools::usb_media_op(action, target_path)
            }
            "workspace_write" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let mode = args
                    .get("mode")
                    .and_then(|v| v.as_str())
                    .unwrap_or("overwrite");
                let search = args.get("search").and_then(|v| v.as_str());
                let mut written = desk_tools::workspace_write_op(path, content, mode, search);
                if written.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    written["post_edit_check"] = super::coder_tools::verify_edited_path(path).await;
                }
                written
            }
            "desktop_open" => {
                let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("");
                let confirmed = args
                    .get("confirmed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || hud_approved;
                if confirmed && target.ends_with(".py") {
                    super::coder_tools::confirm_gui_launch(target).await
                } else {
                    desk_tools::desktop_open_op(target).await
                }
            }
            "glob_files" => {
                let root = args.get("root").and_then(|v| v.as_str()).unwrap_or("~");
                let pattern = args.get("pattern").and_then(|v| v.as_str()).unwrap_or("*");
                super::coder_tools::glob_files_op(root, pattern)
            }
            "grep_content" => {
                let root = args.get("root").and_then(|v| v.as_str()).unwrap_or("~");
                let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                let glob = args.get("glob").and_then(|v| v.as_str());
                let max_hits = args.get("max_hits").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                super::coder_tools::grep_content_op(root, query, glob, max_hits)
            }
            "list_dir" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("~");
                let limit = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(60) as usize;
                super::coder_tools::list_dir_op(path, limit)
            }
            "read_file_range" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let start = args.get("start_line").and_then(|v| v.as_u64()).unwrap_or(1) as usize;
                let end = args.get("end_line").and_then(|v| v.as_u64()).unwrap_or(120) as usize;
                super::coder_tools::read_file_range_op(path, start, end)
            }
            "edit_file" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let old_string = args
                    .get("old_string")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let new_string = args
                    .get("new_string")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let mut edited = super::coder_tools::edit_file_op(path, old_string, new_string);
                if edited.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    let check = super::coder_tools::verify_edited_path(path).await;
                    edited["post_edit_check"] = check;
                }
                edited
            }
            "write_file" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let content = args.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let mut written = super::coder_tools::write_file_op(path, content, hud_approved);
                if written.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    let check = super::coder_tools::verify_edited_path(path).await;
                    written["post_edit_check"] = check;
                }
                written
            }
            "run_command" => {
                let cmd = args.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
                let cwd = args.get("cwd").and_then(|v| v.as_str()).unwrap_or("");
                let timeout_s = args.get("timeout_s").and_then(|v| v.as_u64()).unwrap_or(15);
                super::coder_tools::run_command_op(cmd, cwd, timeout_s, hud_approved).await
            }
            "symbols_outline" => {
                let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
                super::coder_tools::symbols_outline_op(path)
            }
            "inspect_diagnostics" => super::coder_tools::inspect_diagnostics_op(),
            "goal_manage" => run_goal_manage(memory, args).await,
            "mission_manage" => run_mission_manage(args).await,
            other if other.starts_with("mcp__") => {
                crate::mcp::McpRegistry::global()
                    .call_tool(other, args, hud_approved)
                    .await
            }
            other => json!({ "ok": false, "error": format!("unknown tool {other}") }),
        }
    };

    let duration_ms = t0.elapsed().as_millis() as u64;
    let ok = out.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let err_str: String = if ok {
        String::new()
    } else {
        out.get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("failed")
            .chars()
            .take(240)
            .collect()
    };
    if let Some(store) = crate::turn_log::TurnLogStore::global() {
        let rec = crate::turn_log::ToolCallRecord {
            turn_id: turn_id.to_string(),
            ts: jiff::Timestamp::now().to_string(),
            step,
            attempt,
            tool_name: name.to_string(),
            args_hash: crate::turn_log::hash_args(args),
            ok,
            error: err_str.clone(),
            duration_ms,
        };
        record_tool_call_checked(Arc::clone(store), rec).await;
    }
    if !ok {
        if let Some(mem) = memory {
            let m = Arc::clone(mem);
            let title = format!("tool_failure:{name}");
            let body = format!(
                "args={} error={}",
                args,
                out.get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("failed")
            );
            if let Err(err) =
                tokio::task::spawn_blocking(move || m.remember("failure", &title, &body, json!({})))
                    .await
            {
                warn!(error = %err, "failed to spawn failure memory write");
            }
        }
    }
    let summary = super::agent_guard::human_tool_summary(name, args, &out, duration_ms);
    let output_preview = out.to_string().chars().take(4000).collect();
    bb.emit(ButtersauceEvent::trace(
        turn_id,
        TraceEvent::ToolResult {
            step,
            call_id,
            tool: name.to_string(),
            ok,
            summary,
            output_preview,
            duration_ms,
        },
    ))
    .await;
    (out, geo_links)
}

async fn record_tool_call_checked(
    store: Arc<crate::turn_log::TurnLogStore>,
    rec: crate::turn_log::ToolCallRecord,
) {
    let tool = rec.tool_name.clone();
    let turn_id = rec.turn_id.clone();
    match tokio::task::spawn_blocking(move || store.record_tool_call(&rec)).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            warn!(%turn_id, %tool, %err, "failed persisting tool_call record");
        }
        Err(err) => {
            warn!(%turn_id, %tool, %err, "tool_call persistence task failed");
        }
    }
}
