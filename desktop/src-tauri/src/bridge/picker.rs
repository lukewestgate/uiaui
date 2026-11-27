use super::{Desktop, Pulse, Result, TargetRow, pulse_for};
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use uiaui_core::{Backend, Connection, PickerHit, PickerMode, PickerPoint, PickerSample};

const POLL_INTERVAL: Duration = Duration::from_millis(16);
const HOVER_INTERVAL: Duration = Duration::from_millis(40);
const RETRY_INTERVAL: Duration = Duration::from_millis(100);
const PICK_TIMEOUT: Duration = Duration::from_secs(3);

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
    let picker = match &state.picker {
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
            }
        }
    };
    picker.set_mode(mode);
    backend.picker_preview(None);
    Ok(())
}

struct Lookup {
    generation: Option<u64>,
    point: PickerPoint,
    clicked: bool,
    reply: mpsc::Receiver<Result<Option<PickerHit>>>,
}

struct Click {
    point: PickerPoint,
    expires: Instant,
    runtime_id: Option<Vec<i32>>,
}

enum ElementUpdate {
    Hover(PickerPoint, Option<PickerHit>),
    Selected(u64),
    Unavailable,
}

struct ElementPicker {
    lookup: Option<Lookup>,
    click: Option<Click>,
    next_lookup: Instant,
}

impl ElementPicker {
    fn update(
        &mut self,
        backend: &Backend,
        session: u64,
        sample: &PickerSample,
        now: Instant,
    ) -> Option<ElementUpdate> {
        if let Some(point) = sample.click {
            self.click = Some(Click {
                point,
                expires: now + PICK_TIMEOUT,
                runtime_id: None,
            });
            self.next_lookup = now;
            // Wait for the old request to return before queueing more UIA work.
            if let Some(lookup) = &mut self.lookup {
                lookup.generation = None;
            }
        }
        if self
            .click
            .as_ref()
            .is_some_and(|click| now >= click.expires)
        {
            self.click = None;
            return Some(ElementUpdate::Unavailable);
        }
        let update = self.take_result(sample.generation, now);
        if self.lookup.is_none() && now >= self.next_lookup {
            let request = match &self.click {
                Some(click) => Some((click.point, true, click.runtime_id.is_none())),
                None => sample.hover.map(|point| (point, false, false)),
            };
            if let Some((point, clicked, refresh)) = request {
                self.lookup = backend
                    .pick_element(session, point, refresh)
                    .ok()
                    .map(|reply| Lookup {
                        generation: Some(sample.generation),
                        point,
                        clicked,
                        reply,
                    });
                self.next_lookup = now + HOVER_INTERVAL;
            }
        }
        update
    }

    fn take_result(&mut self, generation: u64, now: Instant) -> Option<ElementUpdate> {
        let lookup = self.lookup.as_ref()?;
        let hit = match lookup.reply.try_recv() {
            Ok(result) => result.ok().flatten(),
            Err(mpsc::TryRecvError::Disconnected) => None,
            Err(mpsc::TryRecvError::Empty) => return None,
        };
        let lookup = self.lookup.take().unwrap();
        if lookup.generation != Some(generation) {
            return None;
        }
        if !lookup.clicked {
            return Some(ElementUpdate::Hover(lookup.point, hit));
        }
        let click = self.click.as_mut()?;
        match hit {
            Some(hit)
                if click
                    .runtime_id
                    .as_ref()
                    .is_none_or(|id| *id == hit.runtime_id) =>
            {
                if let Some(id) = hit.id {
                    self.click = None;
                    return Some(ElementUpdate::Selected(id));
                }
                if !hit.runtime_id.is_empty() {
                    click.runtime_id = Some(hit.runtime_id);
                    self.next_lookup = now + RETRY_INTERVAL;
                    return None;
                }
            }
            None if click.runtime_id.is_some() => {
                self.next_lookup = now + RETRY_INTERVAL;
                return None;
            }
            _ => {}
        }
        self.click = None;
        Some(ElementUpdate::Unavailable)
    }
}

fn emit(app: &AppHandle, event: PickEvent) {
    let _ = app.emit("picker-result", event);
}

fn attach_window(backend: &mut Backend, point: PickerPoint) -> Result<PickEvent> {
    let target = point.target()?;
    backend.validate_target(&target)?;
    let session = backend.attach(target)?;
    Ok(PickEvent::Window {
        pulse: pulse_for(&session),
        target: TargetRow {
            key: format!("picked-{}", session.id()),
            pid: session.target().pid,
            name: session.target().label.clone(),
            scope: "window",
        },
    })
}

pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<Desktop>();
        let Ok(picker) = &state.picker else { return };
        let mut generation = 0;
        let mut elements = ElementPicker {
            lookup: None,
            click: None,
            next_lookup: Instant::now(),
        };
        let mut preview = None;
        while app.get_webview_window("main").is_some() {
            let sample = picker.sample();
            let now = Instant::now();
            let mut backend = state.backend.lock().unwrap();
            if !picker.is_current(sample.generation) {
                drop(backend);
                continue;
            }
            if generation != sample.generation {
                generation = sample.generation;
                elements.click = None;
                preview = None;
                elements.next_lookup = now;
            }
            match &sample.mode {
                PickerMode::Off => preview = None,
                PickerMode::Windows => {
                    preview = sample
                        .hover
                        .and_then(PickerPoint::window_bounds)
                        .zip(sample.hover);
                    if (sample.cancelled || sample.click.is_some())
                        && let Some(cancelled) = picker.finish_window(generation)
                    {
                        preview = None;
                        let result = match sample.click {
                            Some(point) if !cancelled => attach_window(&mut backend, point)
                                .unwrap_or_else(|message| PickEvent::WindowError { message }),
                            _ => PickEvent::Cancelled,
                        };
                        emit(&app, result);
                    }
                }
                &PickerMode::Elements { session, .. } => {
                    if backend.session().is_none_or(|active| {
                        active.id() != session
                            || matches!(
                                active.status().connection,
                                Connection::Unavailable | Connection::Detached
                            )
                    }) {
                        state.stop_picker(&backend);
                        preview = None;
                    } else if let Some(update) = elements.update(&backend, session, &sample, now) {
                        match update {
                            ElementUpdate::Hover(point, hit) => {
                                preview =
                                    hit.and_then(|hit| hit.bounds).map(|bounds| (bounds, point));
                            }
                            ElementUpdate::Selected(id) => {
                                emit(&app, PickEvent::Element { session, id })
                            }
                            ElementUpdate::Unavailable => emit(
                                &app,
                                PickEvent::ElementError {
                                    session,
                                    message: "The element could not be found in the target tree."
                                        .into(),
                                },
                            ),
                        }
                    }
                }
            }
            // A provider can take time to return. Releasing the key or leaving the
            // current preview clears it independently of any outstanding lookup.
            preview = preview.filter(|(bounds, point)| {
                sample
                    .hover
                    .is_some_and(|hover| hover.is_inside(*point, *bounds))
            });
            backend.picker_preview(preview.map(|(bounds, _)| bounds));
            drop(backend);
            std::thread::sleep(POLL_INTERVAL);
        }
    });
}
