use crate::{Element, Scope, TargetSpec, TreeView, Visibility};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::path::Path;
use uiautomation::core::UICacheRequest;
use uiautomation::types::{ControlType, Handle, UIProperty};
use uiautomation::variants::{Value, Variant};
use uiautomation::{UIAutomation, UIElement, UITreeWalker};
use windows::Win32::Foundation::{
    CloseHandle, FILETIME, HWND, LPARAM, PROPERTYKEY, RPC_E_CHANGED_MODE, STILL_ACTIVE,
};
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToBSTR};
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::{
    GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
};
use windows::core::{BOOL, Interface, PWSTR};

mod details;
mod events;
pub(crate) mod overlay;
pub(crate) use events::{Subscription, cached_runtime};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub pid: u32,
    pub label: String,
    pub scope: Scope,
    pub(crate) born: u64,
    pub(crate) window: Option<isize>,
    pub(crate) spec: TargetSpec,
}

impl Target {
    /// What identifies this target across restarts of its application.
    pub fn spec(&self) -> &TargetSpec {
        &self.spec
    }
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

/// Returns the process creation time and, when `with_path` is set, its executable path.
pub(crate) fn process_info(pid: u32, with_path: bool) -> Option<(u64, Option<String>)> {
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
        let path = if with_path {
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
            path,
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
    let com = ComScope::enter();
    let mut targets = Vec::new();
    for (pid, windows) in groups {
        let Some((born, path)) = process_info(pid, true) else {
            continue;
        };
        let executable = path
            .as_deref()
            .and_then(|path| Path::new(path).file_name())
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let label = if executable.is_empty() {
            windows[0].title.clone()
        } else {
            executable.clone()
        };
        targets.push(Target {
            pid,
            label: label.clone(),
            scope: Scope::Process,
            born,
            window: None,
            spec: TargetSpec {
                scope: Scope::Process,
                executable: executable.clone(),
                path: path.clone(),
                app_id: None,
                class: None,
                title: label,
            },
        });
        targets.extend(windows.into_iter().map(|w| Target {
            pid,
            label: w.title.clone(),
            scope: Scope::Window,
            born,
            window: Some(w.handle),
            spec: TargetSpec {
                scope: Scope::Window,
                executable: executable.clone(),
                path: path.clone(),
                app_id: com.as_ref().and_then(|_| window_app_id(w.handle)),
                class: window_class(w.handle),
                title: w.title,
            },
        }));
    }
    Ok(targets)
}

fn window_class(handle: isize) -> Option<String> {
    let mut class = [0u16; 256];
    let len = unsafe { GetClassNameW(hwnd(handle), &mut class) }.max(0) as usize;
    (len > 0).then(|| String::from_utf16_lossy(&class[..len]))
}

// System.AppUserModel.ID
const APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
    pid: 5,
};

/// The window's explicit AppUserModelID. Packaged apps hosted by
/// ApplicationFrameHost.exe set it, which tells them apart.
fn window_app_id(handle: isize) -> Option<String> {
    unsafe {
        let store: IPropertyStore = SHGetPropertyStoreForWindow(hwnd(handle)).ok()?;
        let mut value = store.GetValue(&APP_USER_MODEL_ID).ok()?;
        let text = PropVariantToBSTR(&value).ok().map(|text| text.to_string());
        let _ = PropVariantClear(&mut value);
        text.filter(|text| !text.is_empty())
    }
}

/// Initializes COM on the calling thread for its lifetime when it is not
/// initialized already. `None` means COM is unavailable on this thread.
struct ComScope {
    owned: bool,
}

impl ComScope {
    fn enter() -> Option<Self> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if result == RPC_E_CHANGED_MODE {
            Some(Self { owned: false })
        } else {
            result.ok().ok().map(|_| Self { owned: true })
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.owned {
            unsafe { CoUninitialize() }
        }
    }
}

pub(crate) fn hwnd(handle: isize) -> HWND {
    HWND(handle as *mut c_void)
}

pub(crate) fn check_window(target: &Target, handle: isize) -> Result<(), String> {
    let mut pid = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd(handle), Some(&mut pid));
    }
    if pid != target.pid || process_info(pid, false).map(|(born, _)| born) != Some(target.born) {
        return Err("The indexed window or process was replaced.".into());
    }
    Ok(())
}

pub(crate) fn live_bounds(
    node: &UIElement,
    handle: isize,
) -> Result<windows::Win32::Foundation::RECT, String> {
    if node.is_offscreen().map_err(ui_error)? || !window_visible(handle) {
        return Err("The element is off-screen.".into());
    }
    node.get_bounding_rectangle()
        .map(Into::into)
        .map_err(ui_error)
}

fn window_visible(handle: isize) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, IsWindowVisible};
    unsafe { !IsIconic(hwnd(handle)).as_bool() && IsWindowVisible(hwnd(handle)).as_bool() }
}

#[derive(Clone)]
pub(crate) struct Geometry {
    pub bounds: Option<windows::Win32::Foundation::RECT>,
    pub visible: Option<bool>,
    pub selected: Option<bool>,
}

pub(crate) fn cached_geometry(node: &UIElement, handle: isize) -> Geometry {
    Geometry {
        bounds: node.get_cached_bounding_rectangle().ok().map(Into::into),
        visible: cached_visible(node, handle),
        selected: cached_flag(node, UIA_SelectionItemIsSelectedPropertyId),
    }
}

fn cached_flag(node: &UIElement, property: UIA_PROPERTY_ID) -> Option<bool> {
    match cached_value(node, property) {
        Ok(Value::BOOL(value)) => Some(value),
        _ => None,
    }
}

fn cached_visible(node: &UIElement, handle: isize) -> Option<bool> {
    if window_visible(handle) {
        cached_flag(node, UIA_IsOffscreenPropertyId).map(|offscreen| !offscreen)
    } else {
        Some(false)
    }
}

pub(crate) struct Automation {
    pub client: UIAutomation,
    raw_walker: UITreeWalker,
    control_walker: UITreeWalker,
    pub cache: UICacheRequest,
    pub tracking_cache: UICacheRequest,
    details: details::DetailReader,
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
    UIProperty::IsOffscreen,
    UIProperty::RuntimeId,
];

const PATTERNS: &[(&str, UIA_PROPERTY_ID)] = &[
    ("Annotation", UIA_IsAnnotationPatternAvailablePropertyId),
    (
        "CustomNavigation",
        UIA_IsCustomNavigationPatternAvailablePropertyId,
    ),
    ("Dock", UIA_IsDockPatternAvailablePropertyId),
    ("Drag", UIA_IsDragPatternAvailablePropertyId),
    ("DropTarget", UIA_IsDropTargetPatternAvailablePropertyId),
    (
        "ExpandCollapse",
        UIA_IsExpandCollapsePatternAvailablePropertyId,
    ),
    ("Grid", UIA_IsGridPatternAvailablePropertyId),
    ("GridItem", UIA_IsGridItemPatternAvailablePropertyId),
    ("Invoke", UIA_IsInvokePatternAvailablePropertyId),
    (
        "ItemContainer",
        UIA_IsItemContainerPatternAvailablePropertyId,
    ),
    (
        "LegacyIAccessible",
        UIA_IsLegacyIAccessiblePatternAvailablePropertyId,
    ),
    ("MultipleView", UIA_IsMultipleViewPatternAvailablePropertyId),
    ("ObjectModel", UIA_IsObjectModelPatternAvailablePropertyId),
    ("RangeValue", UIA_IsRangeValuePatternAvailablePropertyId),
    ("Scroll", UIA_IsScrollPatternAvailablePropertyId),
    ("ScrollItem", UIA_IsScrollItemPatternAvailablePropertyId),
    ("Selection", UIA_IsSelectionPatternAvailablePropertyId),
    (
        "SelectionItem",
        UIA_IsSelectionItemPatternAvailablePropertyId,
    ),
    ("Selection2", UIA_IsSelectionPattern2AvailablePropertyId),
    ("Spreadsheet", UIA_IsSpreadsheetPatternAvailablePropertyId),
    (
        "SpreadsheetItem",
        UIA_IsSpreadsheetItemPatternAvailablePropertyId,
    ),
    ("Styles", UIA_IsStylesPatternAvailablePropertyId),
    (
        "SynchronizedInput",
        UIA_IsSynchronizedInputPatternAvailablePropertyId,
    ),
    ("Table", UIA_IsTablePatternAvailablePropertyId),
    ("TableItem", UIA_IsTableItemPatternAvailablePropertyId),
    ("Text", UIA_IsTextPatternAvailablePropertyId),
    ("TextChild", UIA_IsTextChildPatternAvailablePropertyId),
    ("TextEdit", UIA_IsTextEditPatternAvailablePropertyId),
    ("Text2", UIA_IsTextPattern2AvailablePropertyId),
    ("Toggle", UIA_IsTogglePatternAvailablePropertyId),
    ("Transform", UIA_IsTransformPatternAvailablePropertyId),
    ("Transform2", UIA_IsTransformPattern2AvailablePropertyId),
    ("Value", UIA_IsValuePatternAvailablePropertyId),
    (
        "VirtualizedItem",
        UIA_IsVirtualizedItemPatternAvailablePropertyId,
    ),
    ("Window", UIA_IsWindowPatternAvailablePropertyId),
];

pub(crate) use details::Details;

impl Automation {
    pub fn new() -> Result<Self, String> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
            .ok()
            .map_err(|e| e.to_string())?;
        let com = Com;
        let client = UIAutomation::new_direct().map_err(ui_error)?;
        let raw_walker = client.get_raw_view_walker().map_err(ui_error)?;
        let control_walker = client.get_control_view_walker().map_err(ui_error)?;
        let cache = client.create_cache_request().map_err(ui_error)?;
        cache
            .set_tree_filter(client.create_true_condition().map_err(ui_error)?)
            .map_err(ui_error)?;
        for property in INDEX_PROPERTIES {
            cache.add_property(*property).map_err(ui_error)?;
        }
        let raw: &IUIAutomationCacheRequest = cache.as_ref();
        let tracking = unsafe { raw.Clone() }.map_err(|error| error.to_string())?;
        for id in [
            UIA_BoundingRectanglePropertyId,
            UIA_SelectionItemIsSelectedPropertyId,
        ] {
            unsafe { tracking.AddProperty(id) }.map_err(|error| error.to_string())?;
        }
        let events = events::event_cache(&client)?;
        let details = details::DetailReader::new();
        Ok(Self {
            client,
            raw_walker,
            control_walker,
            cache,
            tracking_cache: tracking.into(),
            details,
            events,
            _com: com,
        })
    }

    pub fn root(&self, handle: isize) -> Result<UIElement, String> {
        self.client
            .element_from_handle_build_cache(Handle::from(handle), &self.cache)
            .map_err(ui_error)
    }

    pub fn walker(&self, view: TreeView) -> &UITreeWalker {
        match view {
            TreeView::Raw => &self.raw_walker,
            TreeView::Control => &self.control_walker,
        }
    }

    pub fn next(
        &self,
        element: &UIElement,
        sibling: bool,
        view: TreeView,
    ) -> Result<Option<UIElement>, String> {
        let walker: &IUIAutomationTreeWalker = self.walker(view).as_ref();
        let element: &IUIAutomationElement = element.as_ref();
        let cache: &IUIAutomationCacheRequest = self.cache.as_ref();
        let vtable = walker.vtable();
        let next = if sibling {
            vtable.GetNextSiblingElementBuildCache
        } else {
            vtable.GetFirstChildElementBuildCache
        };
        // A null element with a successful HRESULT is the end of this sibling list.
        let mut found = std::ptr::null_mut();
        unsafe {
            next(
                walker.as_raw(),
                element.as_raw(),
                cache.as_raw(),
                &mut found,
            )
        }
        .ok()
        .map_err(|error| format!("Walking the UIA tree: {error}"))?;
        Ok((!found.is_null()).then(|| unsafe { IUIAutomationElement::from_raw(found) }.into()))
    }

    pub fn more_details(&self, node: &UIElement) -> Result<Details, String> {
        self.details.read(&self.client, node, None)
    }

    pub fn selected_details(&self, node: &UIElement, fields: &[&str]) -> Result<Details, String> {
        self.details.read(&self.client, node, Some(fields))
    }
}

pub(crate) fn ui_error(error: uiautomation::errors::Error) -> String {
    format!("{} (0x{:08X})", error, error.code() as u32)
}

fn cached_value(node: &UIElement, property: UIA_PROPERTY_ID) -> Result<Value, String> {
    let raw: &IUIAutomationElement = node.as_ref();
    let value = unsafe { raw.GetCachedPropertyValueEx(property, true) }
        .map(Variant::from)
        .map_err(|e| e.to_string())?;
    value.get_value().map_err(ui_error)
}

pub(crate) fn read_core(node: &UIElement, row: &mut Element, handle: isize) -> Result<(), String> {
    row.name = match cached_value(node, UIA_NamePropertyId)? {
        Value::STRING(value) => Some(value),
        _ => None,
    };
    row.automation_id = match cached_value(node, UIA_AutomationIdPropertyId)? {
        Value::STRING(value) => Some(value),
        _ => None,
    };
    row.control_type = match cached_value(node, UIA_ControlTypePropertyId)? {
        Value::I4(value) => ControlType::try_from(value)
            .ok()
            .map(|kind| format!("{kind:?}")),
        _ => None,
    };
    row.visibility = match cached_visible(node, handle) {
        Some(true) => Visibility::OnScreen,
        Some(false) => Visibility::OffScreen,
        None => Visibility::Unknown,
    };
    Ok(())
}
