use crate::windows_ctl::{WindowAction, apply_window_action, find_window};
use serde::{Deserialize, Serialize};
use std::mem::size_of;
use winbelt_core::{Result, WinBeltError};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, UIA_InvokePatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
use windows::core::{BSTR, Interface};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiNode {
    pub name: String,
    pub control_type: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub automation_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    pub enabled: bool,
    pub rect: UiRect,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<UiNode>,
}

fn init_uia() -> Result<IUIAutomation> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(|e| {
            WinBeltError::Win32 {
                op: "CoCreateInstance(CUIAutomation)",
                message: e.to_string(),
            }
        })
    }
}

/// Inspect the native Windows UI Automation (UIA3) semantic accessibility tree of a window.
pub fn inspect_ui_tree(window_query: &str, max_depth: usize, max_nodes: usize) -> Result<UiNode> {
    let win = find_window(window_query)?;
    let automation = init_uia()?;
    let root = unsafe {
        automation
            .ElementFromHandle(HWND(win.hwnd as *mut _))
            .map_err(|e| WinBeltError::Win32 {
                op: "ElementFromHandle",
                message: e.to_string(),
            })?
    };
    let walker = unsafe {
        automation
            .ControlViewWalker()
            .map_err(|e| WinBeltError::Win32 {
                op: "ControlViewWalker",
                message: e.to_string(),
            })?
    };

    let mut budget = max_nodes.max(1);
    Ok(walk_node(&root, &walker, 0, max_depth, &mut budget))
}

fn walk_node(
    elem: &IUIAutomationElement,
    walker: &IUIAutomationTreeWalker,
    depth: usize,
    max_depth: usize,
    budget: &mut usize,
) -> UiNode {
    let name = unsafe {
        elem.CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default()
    };
    let automation_id = unsafe {
        elem.CurrentAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default()
    };
    let ctrl_id = unsafe { elem.CurrentControlType().map(|c| c.0).unwrap_or(0) };
    let enabled = unsafe {
        elem.CurrentIsEnabled()
            .map(|b| b.as_bool())
            .unwrap_or(false)
    };
    let rect = unsafe {
        elem.CurrentBoundingRectangle()
            .map(|r| UiRect {
                x: r.left,
                y: r.top,
                width: (r.right - r.left).max(0),
                height: (r.bottom - r.top).max(0),
            })
            .unwrap_or(UiRect {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            })
    };

    // Read current text value if ValuePattern is supported
    let value = unsafe {
        elem.GetCurrentPattern(UIA_ValuePatternId)
            .ok()
            .and_then(|u| u.cast::<IUIAutomationValuePattern>().ok())
            .and_then(|vp| vp.CurrentValue().ok())
            .map(|b| b.to_string())
            .filter(|s| !s.is_empty())
    };

    let mut children = Vec::new();
    if depth < max_depth && *budget > 0 {
        let mut child_opt = unsafe { walker.GetFirstChildElement(elem).ok() };
        while let Some(child) = child_opt {
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            children.push(walk_node(&child, walker, depth + 1, max_depth, budget));
            child_opt = unsafe { walker.GetNextSiblingElement(&child).ok() };
        }
    }

    UiNode {
        name,
        control_type: control_type_name(ctrl_id).to_owned(),
        automation_id,
        value,
        enabled,
        rect,
        children,
    }
}

/// Invoke (click/press) a UI element inside a window by name or AutomationId using native UIA3.
pub fn invoke_element(window_query: &str, element_query: &str) -> Result<String> {
    let win = find_window(window_query)?;
    let automation = init_uia()?;
    let root = unsafe {
        automation
            .ElementFromHandle(HWND(win.hwnd as *mut _))
            .map_err(|e| WinBeltError::Win32 {
                op: "ElementFromHandle",
                message: e.to_string(),
            })?
    };
    let walker = unsafe {
        automation
            .ControlViewWalker()
            .map_err(|e| WinBeltError::Win32 {
                op: "ControlViewWalker",
                message: e.to_string(),
            })?
    };

    let target = find_matching_element(&root, &walker, element_query, 0, 12).ok_or_else(|| {
        WinBeltError::Message(format!(
            "No UI element matching '{element_query}' found in window '{}'",
            win.title
        ))
    })?;

    // Try native UIA InvokePattern first (works cleanly even without moving the mouse!)
    unsafe {
        if let Ok(unk) = target.GetCurrentPattern(UIA_InvokePatternId)
            && let Ok(inv) = unk.cast::<IUIAutomationInvokePattern>()
            && inv.Invoke().is_ok()
        {
            let name = target
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            return Ok(format!("Invoked '{name}' via UIA InvokePattern"));
        }
        // Fallback: click bounding rectangle center
        if let Ok(r) = target.CurrentBoundingRectangle() {
            let cx = (r.left + r.right) / 2;
            let cy = (r.top + r.bottom) / 2;
            let _ = apply_window_action(window_query, WindowAction::Focus);
            std::thread::sleep(std::time::Duration::from_millis(40));
            click_point(cx, cy, false, false)?;
            let name = target
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            return Ok(format!("Clicked '{name}' at ({cx}, {cy})"));
        }
    }

    Err(WinBeltError::Message(format!(
        "Matched element '{element_query}' does not expose InvokePattern or clickable bounds"
    )))
}

/// Set text on a named UIA edit control (via `ValuePattern`) or send Unicode keystrokes to the window.
pub fn type_text(window_query: &str, element_query: Option<&str>, text: &str) -> Result<String> {
    let win = find_window(window_query)?;

    if let Some(eq) = element_query {
        let automation = init_uia()?;
        let root = unsafe {
            automation
                .ElementFromHandle(HWND(win.hwnd as *mut _))
                .map_err(|e| WinBeltError::Win32 {
                    op: "ElementFromHandle",
                    message: e.to_string(),
                })?
        };
        let walker = unsafe {
            automation
                .ControlViewWalker()
                .map_err(|e| WinBeltError::Win32 {
                    op: "ControlViewWalker",
                    message: e.to_string(),
                })?
        };
        if let Some(target) = find_matching_element(&root, &walker, eq, 0, 12) {
            unsafe {
                if let Ok(unk) = target.GetCurrentPattern(UIA_ValuePatternId)
                    && let Ok(vp) = unk.cast::<IUIAutomationValuePattern>()
                    && vp.SetValue(&BSTR::from(text)).is_ok()
                {
                    return Ok(format!("Set value on '{eq}' via UIA ValuePattern"));
                }
                let _ = target.SetFocus();
            }
        }
    } else {
        let _ = apply_window_action(window_query, WindowAction::Focus);
        std::thread::sleep(std::time::Duration::from_millis(50));
    }

    send_unicode_text(text)?;
    Ok(format!(
        "Typed {} chars into '{}'",
        text.chars().count(),
        win.title
    ))
}

fn find_matching_element(
    elem: &IUIAutomationElement,
    walker: &IUIAutomationTreeWalker,
    query: &str,
    depth: usize,
    max_depth: usize,
) -> Option<IUIAutomationElement> {
    let ql = query.to_lowercase();
    let name = unsafe {
        elem.CurrentName()
            .map(|b| b.to_string())
            .unwrap_or_default()
    };
    let aid = unsafe {
        elem.CurrentAutomationId()
            .map(|b| b.to_string())
            .unwrap_or_default()
    };
    if depth > 0
        && (name.eq_ignore_ascii_case(query)
            || aid.eq_ignore_ascii_case(query)
            || (!name.is_empty() && name.to_lowercase().contains(&ql)))
    {
        return Some(elem.clone());
    }
    if depth >= max_depth {
        return None;
    }
    let mut child_opt = unsafe { walker.GetFirstChildElement(elem).ok() };
    while let Some(child) = child_opt {
        if let Some(found) = find_matching_element(&child, walker, query, depth + 1, max_depth) {
            return Some(found);
        }
        child_opt = unsafe { walker.GetNextSiblingElement(&child).ok() };
    }
    None
}

/// Click at absolute screen pixel coordinates using Win32 `SetCursorPos` + `SendInput`.
pub fn click_point(x: i32, y: i32, double_click: bool, right_click: bool) -> Result<()> {
    unsafe {
        SetCursorPos(x, y).map_err(|e| WinBeltError::Win32 {
            op: "SetCursorPos",
            message: e.to_string(),
        })?;
        let (down_flag, up_flag) = if right_click {
            (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
        } else {
            (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
        };
        let clicks = if double_click { 2 } else { 1 };
        for _ in 0..clicks {
            let inputs = [
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: down_flag,
                            ..Default::default()
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dwFlags: up_flag,
                            ..Default::default()
                        },
                    },
                },
            ];
            SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    }
    Ok(())
}

/// Send arbitrary Unicode text (ASCII, Chinese, Emoji, symbols) via Win32 `SendInput`.
pub fn send_unicode_text(text: &str) -> Result<()> {
    let mut inputs = Vec::new();
    for unit in text.encode_utf16() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE,
                    ..Default::default()
                },
            },
        });
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0),
                    wScan: unit,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                    ..Default::default()
                },
            },
        });
    }
    if !inputs.is_empty() {
        unsafe {
            SendInput(&inputs, size_of::<INPUT>() as i32);
        }
    }
    Ok(())
}

fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        _ => "Unknown",
    }
}
