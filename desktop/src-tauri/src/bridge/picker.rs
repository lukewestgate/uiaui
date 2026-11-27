use super::{Desktop, Pulse, Result, TargetRow, pulse_for};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use uiaui_core::{Picker, PickerEvent, PickerMode};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Off,
    Elements,
    Windows,
}

#[derive(Clone, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum PickEvent {
    Element { session: u64, id: u64 },
    ElementError { session: u64, message: String },
    Window { pulse: Pulse, target: TargetRow },
    WindowError { message: String },
    Cancelled,
}

#[tauri::command]
pub fn configure_picker(state: State<Desktop>, mode: Mode, session: Option<u64>) -> Result<()> {
    let backend = state.backend.lock().unwrap();
    let mut picker = state.picker.lock().unwrap();
    let picker = match &mut *picker {
        Ok(picker) => picker,
        Err(_) if matches!(mode, Mode::Off) => return Ok(()),
        Err(error) => return Err(error.clone()),
    };
    let mode = match mode {
        Mode::Off => PickerMode::Off,
        Mode::Windows => PickerMode::Windows,
        Mode::Elements => {
            let Some(active) = backend
                .session()
                .filter(|active| Some(active.id()) == session)
            else {
                return Ok(());
            };
            PickerMode::Elements {
                session: active.id(),
                target: active.target().clone(),
                once: false,
            }
        }
    };
    picker.set_mode(&backend, mode);
    Ok(())
}

impl From<PickerEvent> for PickEvent {
    fn from(event: PickerEvent) -> Self {
        match event {
            PickerEvent::Element {
                session,
                result: Ok(id),
            } => Self::Element { session, id },
            PickerEvent::Element {
                session,
                result: Err(message),
            } => Self::ElementError { session, message },
            PickerEvent::Window(Ok(session)) => Self::Window {
                pulse: pulse_for(&session),
                target: TargetRow {
                    key: format!("picked-{}", session.id()),
                    pid: session.target().pid,
                    name: session.target().label.clone(),
                    scope: "window",
                },
            },
            PickerEvent::Window(Err(message)) => Self::WindowError { message },
            PickerEvent::Cancelled => Self::Cancelled,
        }
    }
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<Desktop>();
        while app.get_webview_window("main").is_some() {
            {
                let mut backend = state.backend.lock().unwrap();
                let mut picker = state.picker.lock().unwrap();
                let Ok(picker) = &mut *picker else { return };
                if let Some(event) = picker.poll(&mut backend) {
                    let _ = app.emit("picker-result", PickEvent::from(event));
                }
            }
            std::thread::sleep(Picker::POLL_INTERVAL);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, to_value};

    #[test]
    fn shared_picker_events_preserve_the_frontend_payload() {
        let selected = PickerEvent::Element {
            session: 4,
            result: Ok(12),
        };
        assert_eq!(
            to_value(PickEvent::from(selected)).unwrap(),
            json!({ "kind": "element", "session": 4, "id": 12 })
        );
        let error = PickerEvent::Window(Err("Window closed.".into()));
        assert_eq!(
            to_value(PickEvent::from(error)).unwrap(),
            json!({ "kind": "windowError", "message": "Window closed." })
        );
        assert_eq!(
            to_value(PickEvent::from(PickerEvent::Cancelled)).unwrap(),
            json!({ "kind": "cancelled" })
        );
    }
}
