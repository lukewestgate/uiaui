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
    Elements {
        session: u64,
        target: Target,
        once: bool,
    },
    Windows,
}

impl PickerMode {
    fn accepts_input(&self, key_held: impl FnOnce() -> bool) -> bool {
        match self {
            Self::Off => false,
            Self::Elements { once: false, .. } => key_held(),
            Self::Windows | Self::Elements { once: true, .. } => true,
        }
    }

    fn is_one_shot(&self) -> bool {
        matches!(self, Self::Windows | Self::Elements { once: true, .. })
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
    click_captured: bool,
    cancelled: bool,
    swallow_click_up: bool,
    swallow_escape_up: bool,
}

impl Input {
    fn reset(&mut self) {
        self.generation += 1;
        self.click = None;
        self.click_captured = false;
        self.cancelled = false;
    }

    fn capture_click(&mut self, point: PickerPoint) {
        if !self.mode.is_one_shot() || !self.click_captured {
            self.click = Some(point);
        }
        self.click_captured = true;
        self.swallow_click_up = true;
    }

    fn cancel_on_escape(&mut self) -> bool {
        if !self.mode.is_one_shot() {
            return self.swallow_escape_up;
        }
        self.click = None;
        self.cancelled = true;
        self.swallow_escape_up = true;
        true
    }
}

impl PickerInput {
    fn new(key: Option<u8>) -> Self {
        Self(Arc::new(Mutex::new(Input {
            mode: PickerMode::Off,
            key,
            generation: 0,
            click: None,
            click_captured: false,
            cancelled: false,
            swallow_click_up: false,
            swallow_escape_up: false,
        })))
    }

    pub fn start(key: Option<u8>) -> Result<Self, String> {
        let input = Self::new(key);
        let weak = Arc::downgrade(&input.0);
        let (ready, result) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("uia-picker-input".into())
            .spawn(move || run(weak, ready))
            .map_err(|error| format!("Starting picker input: {error}"))?;
        result
            .recv()
            .map_err(|_| "Picker input stopped.".to_owned())??;
        Ok(input)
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
            if matches!(input.mode, PickerMode::Elements { once: false, .. }) {
                input.reset();
            }
        }
    }

    pub fn finish_once(&self, generation: u64) -> Option<bool> {
        let mut input = self.0.lock().unwrap();
        if input.generation != generation || !input.mode.is_one_shot() {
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
                input.capture_click(picked);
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
                input.cancel_on_escape()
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

    fn element_mode(once: bool) -> PickerMode {
        PickerMode::Elements {
            session: 1,
            target: Target {
                pid: 1,
                label: "Target".into(),
                scope: crate::Scope::Window,
                born: 0,
                window: Some(1),
                spec: crate::TargetSpec::default(),
            },
            once,
        }
    }

    #[test]
    fn only_persistent_element_picking_requires_the_hotkey() {
        assert!(PickerMode::Windows.accepts_input(|| false));
        assert!(!PickerMode::Off.accepts_input(|| true));
        assert!(element_mode(true).accepts_input(|| false));
        assert!(!element_mode(false).accepts_input(|| false));
        assert!(element_mode(false).accepts_input(|| true));
    }

    #[test]
    fn escape_takes_precedence_after_the_first_one_shot_click() {
        for mode in [PickerMode::Windows, element_mode(true)] {
            let point = PickerPoint {
                point: POINT::default(),
                window: 1,
                pid: 1,
            };
            let input = PickerInput(Arc::new(Mutex::new(Input {
                mode,
                key: None,
                generation: 1,
                click: None,
                click_captured: false,
                cancelled: false,
                swallow_click_up: false,
                swallow_escape_up: false,
            })));
            {
                let mut state = input.0.lock().unwrap();
                state.capture_click(point);
                assert_eq!(state.click.take(), Some(point));
                state.capture_click(point);
                assert_eq!(state.click, None);
                assert!(state.cancel_on_escape());
            }
            assert_eq!(input.finish_once(1), Some(true));
            assert_eq!(input.finish_once(1), None);
            let state = input.0.lock().unwrap();
            assert_eq!(state.mode, PickerMode::Off);
            assert!(state.swallow_click_up);
            assert!(state.swallow_escape_up);
        }
    }
}
