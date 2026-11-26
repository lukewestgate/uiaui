use crate::Element;
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::Path;
use uiautomation::core::UICacheRequest;
use uiautomation::types::{Handle, UIProperty};
use uiautomation::{UIAutomation, UIElement, UITreeWalker};
use windows::Win32::Foundation::{CloseHandle, E_POINTER, FILETIME, HWND, LPARAM, STILL_ACTIVE};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::{IUIAutomationElement, UIA_PROPERTY_ID};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

mod events;
pub(crate) mod overlay;
pub(crate) use events::{Subscription, cached_runtime};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Process,
    Window,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub pid: u32,
    pub label: String,
    pub scope: Scope,
    pub(crate) born: u64,
    pub(crate) window: Option<isize>,
}

pub(crate) struct Window {
    pub handle: isize,
    pub pid: u32,
    pub title: String,
    pub visible: bool,
}

pub(crate) fn enumerate() -> Result<Vec<Window>, String> {
    unsafe extern "system" fn collect(hwnd: HWND, arg: LPARAM) -> BOOL {
        let windows = unsafe { &mut *(arg.0 as *mut Vec<Window>) };
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
        }
        if pid != 0 && pid != std::process::id() {
            let mut title = [0u16; 512];
            let len = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
            windows.push(Window {
                handle: hwnd.0 as isize,
                pid,
                title: String::from_utf16_lossy(&title[..len]),
                visible: unsafe { IsWindowVisible(hwnd).as_bool() },
            });
        }
        BOOL(1)
    }
    let mut windows = Vec::<Window>::new();
    unsafe {
        EnumWindows(
            Some(collect),
            LPARAM(&mut windows as *mut Vec<Window> as isize),
        )
    }
    .map_err(|e| format!("Enumerating windows: {e}"))?;
    windows.sort_by_key(|window| (!window.visible, window.handle));
    Ok(windows)
}

pub(crate) fn process_info(pid: u32, with_name: bool) -> Option<(u64, Option<String>)> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let (mut created, mut exited, mut kernel, mut user) = (
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
            FILETIME::default(),
        );
        let times = GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user);
        let mut exit_code = 0;
        let exit = GetExitCodeProcess(process, &mut exit_code);
        let name = if with_name {
            let mut path = vec![0u16; 32768];
            let mut len = path.len() as u32;
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(path.as_mut_ptr()),
                &mut len,
            )
            .ok()
            .map(|_| String::from_utf16_lossy(&path[..len as usize]))
            .and_then(|path| {
                Path::new(&path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
        } else {
            None
        };
        let _ = CloseHandle(process);
        times.ok()?;
        exit.ok()?;
        if exit_code != STILL_ACTIVE.0 as u32 {
            return None;
        }
        Some((
            (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime),
            name,
        ))
    }
}

pub(crate) fn targets() -> Result<Vec<Target>, String> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for window in enumerate()?
        .into_iter()
        .filter(|w| w.visible && !w.title.is_empty())
    {
        groups.entry(window.pid).or_default().push(window);
    }
    let mut targets = Vec::new();
    for (pid, windows) in groups {
        let Some((born, name)) = process_info(pid, true) else {
            continue;
        };
        let label = name.unwrap_or_else(|| windows[0].title.clone());
        targets.push(Target {
            pid,
            label,
            scope: Scope::Process,
            born,
            window: None,
        });
        targets.extend(windows.into_iter().map(|w| Target {
            pid,
            label: w.title,
            scope: Scope::Window,
            born,
            window: Some(w.handle),
        }));
    }
    Ok(targets)
}

pub(crate) fn hwnd(handle: isize) -> HWND {
    HWND(handle as *mut c_void)
}

pub(crate) fn live_bounds(
    node: &UIElement,
    handle: isize,
) -> Result<windows::Win32::Foundation::RECT, String> {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    if node.is_offscreen().map_err(ui_error)?
        || unsafe { IsIconic(hwnd(handle)).as_bool() || !IsWindowVisible(hwnd(handle)).as_bool() }
    {
        return Err("The element is off-screen.".into());
    }
    node.get_bounding_rectangle()
        .map(Into::into)
        .map_err(ui_error)
}

pub(crate) struct Automation {
    pub client: UIAutomation,
    pub walker: UITreeWalker,
    pub cache: UICacheRequest,
    events: UICacheRequest,
    _com: Com,
}

struct Com;
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

const INDEX_PROPERTIES: &[UIProperty] = &[
    UIProperty::Name,
    UIProperty::AutomationId,
    UIProperty::ControlType,
    UIProperty::RuntimeId,
];

impl Automation {
    pub fn new() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| e.to_string())?;
        let com = Com;
        let client = UIAutomation::new_direct().map_err(ui_error)?;
        let walker = client.get_raw_view_walker().map_err(ui_error)?;
        let cache = client.create_cache_request().map_err(ui_error)?;
        cache
            .set_tree_filter(client.create_true_condition().map_err(ui_error)?)
            .map_err(ui_error)?;
        for property in INDEX_PROPERTIES {
            cache.add_property(*property).map_err(ui_error)?;
        }
        let events = events::event_cache(&client)?;
        Ok(Self {
            client,
            walker,
            cache,
            events,
            _com: com,
        })
    }

    pub fn root(&self, handle: isize) -> Result<UIElement, String> {
        self.client
            .element_from_handle_build_cache(Handle::from(handle), &self.cache)
            .map_err(ui_error)
    }

    pub fn next(&self, element: &UIElement, sibling: bool) -> Result<Option<UIElement>, String> {
        let result = if sibling {
            self.walker
                .get_next_sibling_build_cache(element, &self.cache)
        } else {
            self.walker
                .get_first_child_build_cache(element, &self.cache)
        };
        match result {
            Ok(node) => Ok(Some(node)),
            // windows-rs reports a successful COM call returning a null interface as E_POINTER.
            Err(error) if error.result() == Some(E_POINTER) => Ok(None),
            Err(error) => Err(ui_error(error)),
        }
    }
}

pub(crate) fn ui_error(error: uiautomation::errors::Error) -> String {
    format!("{} (0x{:08X})", error, error.code() as u32)
}

fn cached_property(node: &UIElement, property: UIProperty) -> Result<Option<String>, String> {
    let raw: &IUIAutomationElement = node.as_ref();
    let value = unsafe { raw.GetCachedPropertyValueEx(UIA_PROPERTY_ID(property as i32), true) }
        .map(uiautomation::variants::Variant::from)
        .map_err(|e| e.to_string())?;
    Ok(value.is_string().then(|| value.to_string()))
}

pub(crate) fn read_core(node: &UIElement, row: &mut Element) -> Result<(), String> {
    row.name = cached_property(node, UIProperty::Name)?;
    row.automation_id = cached_property(node, UIProperty::AutomationId)?;
    row.control_type = node
        .get_cached_control_type()
        .ok()
        .map(|kind| format!("{kind:?}"));
    Ok(())
}

pub(crate) fn more_details(node: &UIElement) -> Vec<(&'static str, Option<String>)> {
    let properties = [
        ("Class", UIProperty::ClassName),
        ("Framework", UIProperty::FrameworkId),
        ("Help text", UIProperty::HelpText),
        ("Enabled", UIProperty::IsEnabled),
        ("Off-screen", UIProperty::IsOffscreen),
        ("Keyboard focusable", UIProperty::IsKeyboardFocusable),
    ];
    let raw: &IUIAutomationElement = node.as_ref();
    properties
        .into_iter()
        .map(|(name, property)| {
            let value =
                unsafe { raw.GetCurrentPropertyValueEx(UIA_PROPERTY_ID(property as i32), true) }
                    .ok()
                    .map(uiautomation::variants::Variant::from)
                    .filter(|value| value.is_string() || value.get_type().0 == 11)
                    .map(|value| value.to_string());
            (name, value)
        })
        .collect()
}

pub(crate) fn patterns(node: &UIElement) -> Vec<String> {
    use windows::Win32::UI::Accessibility::*;
    let known = [
        ("Invoke", UIA_InvokePatternId),
        ("Selection", UIA_SelectionPatternId),
        ("Value", UIA_ValuePatternId),
        ("RangeValue", UIA_RangeValuePatternId),
        ("Scroll", UIA_ScrollPatternId),
        ("ExpandCollapse", UIA_ExpandCollapsePatternId),
        ("Grid", UIA_GridPatternId),
        ("GridItem", UIA_GridItemPatternId),
        ("Window", UIA_WindowPatternId),
        ("SelectionItem", UIA_SelectionItemPatternId),
        ("Text", UIA_TextPatternId),
        ("Toggle", UIA_TogglePatternId),
        ("Transform", UIA_TransformPatternId),
        ("ScrollItem", UIA_ScrollItemPatternId),
        ("ItemContainer", UIA_ItemContainerPatternId),
        ("VirtualizedItem", UIA_VirtualizedItemPatternId),
    ];
    let raw: &IUIAutomationElement = node.as_ref();
    known
        .into_iter()
        .filter_map(|(name, id)| {
            unsafe { raw.GetCurrentPattern(id) }
                .ok()
                .map(|_| name.to_owned())
        })
        .collect()
}
