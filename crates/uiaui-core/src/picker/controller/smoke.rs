use super::*;
use crate::picker::{INPUT, keyboard, mouse, point_at};
use crate::{Config, Scope, Target, platform};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::sync::Arc;
use std::thread;
use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::CREATE_NO_WINDOW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, HC_ACTION, KBDLLHOOKSTRUCT, LLKHF_UP, MSLLHOOKSTRUCT, WM_KEYDOWN,
    WM_KEYUP, WM_LBUTTONDOWN, WM_LBUTTONUP,
};

struct Fixture(Child);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = check() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "The picker smoke test timed out."
        );
        thread::sleep(Picker::POLL_INTERVAL);
    }
}

fn capture_click(point: POINT) {
    let event = MSLLHOOKSTRUCT {
        pt: point,
        ..Default::default()
    };
    let data = LPARAM((&event as *const MSLLHOOKSTRUCT) as isize);
    for message in [WM_LBUTTONDOWN, WM_LBUTTONUP] {
        let reply = unsafe { mouse(HC_ACTION as i32, WPARAM(message as usize), data) };
        assert_eq!(reply.0, 1, "The picker should capture both mouse events.");
    }
}

fn capture_escape() {
    let mut event = KBDLLHOOKSTRUCT {
        vkCode: 27,
        ..Default::default()
    };
    for message in [WM_KEYDOWN, WM_KEYUP] {
        if message == WM_KEYUP {
            event.flags = LLKHF_UP;
        }
        let data = LPARAM((&event as *const KBDLLHOOKSTRUCT) as isize);
        let reply = unsafe { keyboard(HC_ACTION as i32, WPARAM(message as usize), data) };
        assert_eq!(reply.0, 1, "The picker should capture both Escape events.");
    }
}

fn poll_at(picker: &mut Picker, backend: &mut Backend, point: PickerPoint) -> Option<PickerEvent> {
    let mut sample = picker.input.sample();
    sample.hover = (!sample.cancelled).then_some(point);
    picker.poll_sample(backend, sample)
}

fn element_mode(session: &Session, once: bool) -> PickerMode {
    PickerMode::Elements {
        session: session.id(),
        target: session.target().clone(),
        once,
    }
}

#[test]
#[ignore = "requires an interactive Windows desktop and a temporary Windows Forms fixture"]
fn native_picker_smoke() {
    let fixture = Fixture(
        Command::new("powershell.exe")
            .creation_flags(CREATE_NO_WINDOW.0)
            .args([
                "-NoProfile",
                "-STA",
                "-NonInteractive",
                "-Command",
                r#"
            Add-Type -AssemblyName System.Windows.Forms
            $target = [Windows.Forms.Form]::new()
            $target.Text = 'UIA Picker Smoke Target'
            $target.StartPosition = 'Manual'
            $target.SetBounds(50, 60, 310, 190)
            $target.TopMost = $true
            $button = [Windows.Forms.Button]::new()
            $button.Text = 'Pick fixture control'
            $button.SetBounds(20, 20, 190, 45)
            $target.Controls.Add($button)
            $target.Show()
            $foreground = [Windows.Forms.Form]::new()
            $foreground.Text = 'UIA Picker Smoke Foreground'
            $foreground.StartPosition = 'Manual'
            $foreground.SetBounds(380, 60, 240, 110)
            $foreground.TopMost = $true
            [void]$foreground.ShowDialog()
        "#,
            ])
            .spawn()
            .unwrap(),
    );
    let mut backend = Backend::with_config(Config {
        background: false,
        events: false,
        ..Config::default()
    })
    .unwrap();
    let target: Target = wait_for(Duration::from_secs(8), || {
        backend.targets().unwrap().into_iter().find(|target| {
            target.pid == fixture.0.id()
                && target.scope == Scope::Window
                && target.label == "UIA Picker Smoke Target"
        })
    });
    let mut point = POINT { x: 50, y: 40 };
    unsafe {
        let previous = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let found = ClientToScreen(platform::hwnd(target.window.unwrap()), &mut point);
        if !previous.is_invalid() {
            SetThreadDpiAwarenessContext(previous);
        }
        assert!(found.as_bool());
    }
    let picked = wait_for(Duration::from_secs(3), || {
        if unsafe { GetForegroundWindow() } == platform::hwnd(target.window.unwrap()) {
            return None;
        }
        point_at(point, &PickerMode::Windows).filter(|window| Some(window.window) == target.window)
    });
    // Feed the native callbacks directly so the smoke test never takes over the
    // user's mouse or keyboard. Target hit-testing and UIA lookups stay native.
    let mut picker = Picker::with_input(PickerInput::new(None));
    INPUT.with(|input| *input.borrow_mut() = Arc::downgrade(&picker.input.0));

    let current = backend.attach(target.clone()).unwrap();
    picker.set_mode(&backend, PickerMode::Windows);
    assert!(poll_at(&mut picker, &mut backend, picked).is_none());
    assert!(picker.preview.is_some());
    capture_escape();
    assert!(matches!(
        poll_at(&mut picker, &mut backend, picked),
        Some(PickerEvent::Cancelled)
    ));
    assert!(picker.preview.is_none());
    assert_eq!(backend.session().unwrap().id(), current.id());

    picker.set_mode(&backend, PickerMode::Windows);
    capture_click(point);
    let Some(PickerEvent::Window(Ok(session))) = poll_at(&mut picker, &mut backend, picked) else {
        panic!("Expected the window picker to attach to the fixture.");
    };
    assert_eq!(session.target(), &target);
    assert_ne!(session.id(), current.id());
    assert!(picker.preview.is_none());

    picker.set_mode(&backend, element_mode(&session, true));
    capture_click(point);
    assert!(poll_at(&mut picker, &mut backend, picked).is_none());
    capture_escape();
    assert!(matches!(
        poll_at(&mut picker, &mut backend, picked),
        Some(PickerEvent::Cancelled)
    ));
    assert!(picker.preview.is_none());
    assert_eq!(backend.session().unwrap().id(), session.id());

    let session = backend.attach(target).unwrap();
    assert!(session.status().partial);
    assert_eq!(session.status().indexed, 0);
    picker.set_mode(&backend, element_mode(&session, true));
    capture_click(point);
    let event = wait_for(Duration::from_secs(5), || {
        poll_at(&mut picker, &mut backend, picked)
    });
    let PickerEvent::Element {
        session: owner,
        result: Ok(id),
    } = event
    else {
        panic!("Expected the click on the unindexed branch to resolve.");
    };
    assert_eq!(owner, session.id());
    assert_eq!(
        session.element(id).unwrap().name.as_deref(),
        Some("Pick fixture control")
    );
    assert!(picker.preview.is_none());

    picker.set_mode(&backend, element_mode(&session, false));
    wait_for(Duration::from_secs(5), || {
        poll_at(&mut picker, &mut backend, picked);
        picker.preview.is_some().then_some(())
    });
    // Supply the click after the hold-key gate, which has its own unit test.
    picker.input.0.lock().unwrap().capture_click(picked);
    let event = wait_for(Duration::from_secs(5), || {
        poll_at(&mut picker, &mut backend, picked)
    });
    assert!(
        matches!(event, PickerEvent::Element { session: owner, result: Ok(revealed) }
        if owner == session.id() && revealed == id)
    );
    assert_eq!(picker.input.sample().mode, element_mode(&session, false));
    picker.set_mode(&backend, PickerMode::Off);
    assert!(picker.preview.is_none());
}
