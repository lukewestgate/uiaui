use crate::{ElementId, Target, platform};
use std::cell::RefCell;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::*;

mod controller;
pub use controller::{Picker, PickerEvent};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PickerMode {
    Off,
    Elements { session: u64, target: Target },
    Windows,
}

impl PickerMode {
    fn accepts_input(&self, key_held: impl FnOnce() -> bool) -> bool {
        match self {
            Self::Off => false,
            Self::Elements { .. } => key_held(),
            Self::Windows => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PickerPoint {
    pub(crate) point: POINT,
    pub(crate) window: isize,
    pid: u32,
}

impl PickerPoint {
    pub fn target(self) -> Result<Target, String> {
        platform::targets()?
            .into_iter()
            .find(|target| target.window == Some(self.window) && target.pid == self.pid)
            .ok_or_else(|| "The picked window is no longer available.".into())
    }

    pub fn window_bounds(self) -> Option<RECT> {
        let mut bounds = RECT::default();
        unsafe {
            let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let result = GetWindowRect(platform::hwnd(self.window), &mut bounds);
            if !previous.is_invalid() {
                SetThreadDpiAwarenessContext(previous);
            }
            result.ok().map(|_| bounds)
        }
    }

    pub fn is_inside(self, other: Self, bounds: RECT) -> bool {
        self.window == other.window
            && self.pid == other.pid
            && (bounds.left..bounds.right).contains(&self.point.x)
            && (bounds.top..bounds.bottom).contains(&self.point.y)
    }
}

pub(crate) struct PickerHit {
    pub id: Option<ElementId>,
    pub bounds: Option<RECT>,
    pub runtime_id: Vec<i32>,
}

struct PickerSample {
    pub generation: u64,
    pub mode: PickerMode,
    pub hover: Option<PickerPoint>,
    pub click: Option<PickerPoint>,
    pub cancelled: bool,
}

struct PickerInput(Arc<Mutex<Input>>);

struct Input {
    mode: PickerMode,
    key: Option<u8>,
    generation: u64,
    click: Option<PickerPoint>,
    cancelled: bool,
    swallow_click_up: bool,
    swallow_escape_up: bool,
}

impl Input {
    fn reset(&mut self) {
        self.generation += 1;
        self.click = None;
        self.cancelled = false;
    }
}

impl PickerInput {
    pub fn start(key: Option<u8>) -> Result<Self, String> {
        let state = Arc::new(Mutex::new(Input {
            mode: PickerMode::Off,
            key,
            generation: 0,
            click: None,
            cancelled: false,
            swallow_click_up: false,
            swallow_escape_up: false,
        }));
        let weak = Arc::downgrade(&state);
        let (ready, result) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("uia-picker-input".into())
            .spawn(move || run(weak, ready))
            .map_err(|error| format!("Starting picker input: {error}"))?;
        result
            .recv()
            .map_err(|_| "Picker input stopped.".to_owned())??;
        Ok(Self(state))
    }

    pub fn set_mode(&self, mode: PickerMode) {
        let mut input = self.0.lock().unwrap();
        if input.mode != mode {
            input.mode = mode;
            input.reset();
        }
    }

    pub fn set_key(&self, key: u8) {
        let mut input = self.0.lock().unwrap();
        if input.key != Some(key) {
            input.key = Some(key);
            if matches!(input.mode, PickerMode::Elements { .. }) {
                input.reset();
            }
        }
    }

    pub fn finish_window(&self, generation: u64) -> Option<bool> {
        let mut input = self.0.lock().unwrap();
        if input.generation != generation || input.mode != PickerMode::Windows {
            return None;
        }
        let cancelled = input.cancelled;
        input.mode = PickerMode::Off;
        input.reset();
        Some(cancelled)
    }

    pub fn sample(&self) -> PickerSample {
        let (mut sample, key) = {
            let mut input = self.0.lock().unwrap();
            (
                PickerSample {
                    generation: input.generation,
                    mode: input.mode.clone(),
                    hover: None,
                    click: input.click.take(),
                    cancelled: input.cancelled,
                },
                input.key,
            )
        };
        if !sample.cancelled && sample.mode.accepts_input(|| key.is_some_and(key_down)) {
            let mut point = POINT::default();
            if unsafe { GetPhysicalCursorPos(&mut point) }.is_ok() {
                sample.hover = point_at(point, &sample.mode);
            }
        }
        sample
    }
}

fn key_down(key: u8) -> bool {
    (unsafe { GetAsyncKeyState(i32::from(key)) }) < 0
}

fn point_at(point: POINT, mode: &PickerMode) -> Option<PickerPoint> {
    unsafe {
        let hit = WindowFromPhysicalPoint(point);
        let window = GetAncestor(hit, GA_ROOT);
        if window.is_invalid() {
            return None;
        }
        let mut pid = 0;
        GetWindowThreadProcessId(window, Some(&mut pid));
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let handle = window.0 as isize;
        let eligible = match mode {
            PickerMode::Off => false,
            PickerMode::Windows => {
                window != GetDesktopWindow()
                    && window != GetShellWindow()
                    && IsWindowVisible(window).as_bool()
                    && !IsIconic(window).as_bool()
                    && GetWindowTextLengthW(window) > 0
            }
            PickerMode::Elements { target, .. } => {
                pid == target.pid && target.window.is_none_or(|selected| selected == handle)
            }
        };
        eligible.then_some(PickerPoint {
            point,
            window: handle,
            pid,
        })
    }
}

thread_local! {
    static INPUT: RefCell<Weak<Mutex<Input>>> = const { RefCell::new(Weak::new()) };
}

fn run(state: Weak<Mutex<Input>>, ready: mpsc::SyncSender<Result<(), String>>) {
    INPUT.with(|input| *input.borrow_mut() = state.clone());
    let hooks = unsafe {
        GetModuleHandleW(None).and_then(|module| {
            let mouse = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), Some(module.into()), 0)?;
            match SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), Some(module.into()), 0) {
                Ok(keyboard) => Ok((mouse, keyboard)),
                Err(error) => {
                    let _ = UnhookWindowsHookEx(mouse);
                    Err(error)
                }
            }
        })
    };
    let (mouse, keyboard) = match hooks {
        Ok(hooks) => hooks,
        Err(error) => {
            let _ = ready.send(Err(format!("Could not start picker input: {error}")));
            return;
        }
    };
    let _ = ready.send(Ok(()));
    unsafe {
        let mut message = MSG::default();
        while state.strong_count() != 0 {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            MsgWaitForMultipleObjects(None, false, 100, QS_ALLINPUT);
        }
        let _ = UnhookWindowsHookEx(keyboard);
        let _ = UnhookWindowsHookEx(mouse);
    }
}

unsafe extern "system" fn mouse(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    let kind = message.0 as u32;
    if code == HC_ACTION as i32 && matches!(kind, WM_LBUTTONDOWN | WM_LBUTTONUP) {
        let event = unsafe { &*(data.0 as *const MSLLHOOKSTRUCT) };
        if event.flags & LLMHF_INJECTED == 0
            && with_input(|input| {
                if kind == WM_LBUTTONUP {
                    return std::mem::take(&mut input.swallow_click_up);
                }
                if input.cancelled || !input.mode.accepts_input(|| input.key.is_some_and(key_down))
                {
                    return false;
                }
                let Some(picked) = point_at(event.pt, &input.mode) else {
                    return false;
                };
                input.click = Some(picked);
                input.swallow_click_up = true;
                true
            })
        {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, message, data) }
}

unsafe extern "system" fn keyboard(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let event = unsafe { &*(data.0 as *const KBDLLHOOKSTRUCT) };
        if event.vkCode == 27
            && !event.flags.contains(LLKHF_INJECTED)
            && with_input(|input| {
                if event.flags.contains(LLKHF_UP) {
                    return std::mem::take(&mut input.swallow_escape_up);
                }
                if input.mode != PickerMode::Windows {
                    return input.swallow_escape_up;
                }
                input.click = None;
                input.cancelled = true;
                input.swallow_escape_up = true;
                true
            })
        {
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, message, data) }
}

fn with_input(callback: impl FnOnce(&mut Input) -> bool) -> bool {
    INPUT.with(|input| {
        input
            .borrow()
            .upgrade()
            .is_some_and(|input| input.lock().is_ok_and(|mut input| callback(&mut input)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_element_picking_requires_the_hotkey() {
        let element_mode = PickerMode::Elements {
            session: 1,
            target: Target {
                pid: 1,
                label: "Target".into(),
                scope: crate::Scope::Window,
                born: 0,
                window: Some(1),
            },
        };
        assert!(PickerMode::Windows.accepts_input(|| false));
        assert!(!PickerMode::Off.accepts_input(|| true));
        assert!(!element_mode.accepts_input(|| false));
        assert!(element_mode.accepts_input(|| true));
    }

    #[test]
    fn escape_takes_precedence_over_a_sampled_window_click() {
        let input = PickerInput(Arc::new(Mutex::new(Input {
            mode: PickerMode::Windows,
            key: Some(17),
            generation: 1,
            click: None,
            cancelled: false,
            swallow_click_up: true,
            swallow_escape_up: false,
        })));
        input.0.lock().unwrap().cancelled = true;

        assert_eq!(input.finish_window(1), Some(true));
        assert_eq!(input.finish_window(1), None);
        let state = input.0.lock().unwrap();
        assert_eq!(state.mode, PickerMode::Off);
        assert!(state.swallow_click_up);
    }
}
