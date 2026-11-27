use super::{PickerHit, PickerInput, PickerMode, PickerPoint, PickerSample};
use crate::{Backend, Connection, ElementId, Session};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::RECT;

const HOVER_INTERVAL: Duration = Duration::from_millis(40);
const RETRY_INTERVAL: Duration = Duration::from_millis(100);
const PICK_TIMEOUT: Duration = Duration::from_secs(3);

pub enum PickerEvent {
    Element {
        session: u64,
        result: Result<ElementId, String>,
    },
    Window(Result<Session, String>),
    Cancelled,
}

pub struct Picker {
    input: PickerInput,
    generation: u64,
    elements: ElementPicker,
    preview: Option<(RECT, PickerPoint)>,
}

impl Picker {
    pub const POLL_INTERVAL: Duration = Duration::from_millis(16);

    pub fn start(key: Option<u8>) -> Result<Self, String> {
        Ok(Self::with_input(PickerInput::start(key)?))
    }

    fn with_input(input: PickerInput) -> Self {
        Self {
            input,
            generation: 0,
            elements: ElementPicker {
                lookup: None,
                click: None,
                next_lookup: Instant::now(),
            },
            preview: None,
        }
    }

    pub fn set_mode(&mut self, backend: &Backend, mode: PickerMode) {
        self.input.set_mode(mode);
        self.preview = None;
        backend.picker_preview(None);
    }

    pub fn set_key(&mut self, key: u8) {
        self.input.set_key(key);
    }

    pub fn poll(&mut self, backend: &mut Backend) -> Option<PickerEvent> {
        let sample = self.input.sample();
        self.poll_sample(backend, sample)
    }

    fn poll_sample(&mut self, backend: &mut Backend, sample: PickerSample) -> Option<PickerEvent> {
        let now = Instant::now();
        if self.generation != sample.generation {
            self.generation = sample.generation;
            self.elements.click = None;
            self.elements.next_lookup = now;
            self.preview = None;
        }

        let event = match &sample.mode {
            PickerMode::Off => None,
            PickerMode::Windows => self.poll_window(backend, &sample),
            &PickerMode::Elements { session, once, .. } => {
                let event = if sample.cancelled {
                    Some(PickerEvent::Cancelled)
                } else {
                    self.poll_element(backend, session, once, &sample, now)
                };
                if once && event.is_some() {
                    let cancelled = self.input.finish_once(sample.generation)?;
                    self.preview = None;
                    if cancelled {
                        Some(PickerEvent::Cancelled)
                    } else {
                        event
                    }
                } else {
                    event
                }
            }
        };
        // Clear a preview as soon as the key is released or the pointer moves
        // outside it, even while a provider lookup is outstanding.
        self.preview = self.preview.filter(|(bounds, point)| {
            sample
                .hover
                .is_some_and(|hover| hover.is_inside(*point, *bounds))
        });
        backend.picker_preview(self.preview.map(|(bounds, _)| bounds));
        event
    }

    fn poll_window(&mut self, backend: &mut Backend, sample: &PickerSample) -> Option<PickerEvent> {
        self.preview = sample
            .hover
            .and_then(PickerPoint::window_bounds)
            .zip(sample.hover);
        if !sample.cancelled && sample.click.is_none() {
            return None;
        }
        let cancelled = self.input.finish_once(sample.generation)?;
        self.preview = None;
        match sample.click {
            Some(point) if !cancelled => {
                backend.picker_preview(None);
                Some(PickerEvent::Window(attach_window(backend, point)))
            }
            _ => Some(PickerEvent::Cancelled),
        }
    }

    fn poll_element(
        &mut self,
        backend: &Backend,
        session: u64,
        once: bool,
        sample: &PickerSample,
        now: Instant,
    ) -> Option<PickerEvent> {
        if backend.session().is_none_or(|active| {
            active.id() != session
                || matches!(
                    active.status().connection,
                    Connection::Unavailable | Connection::Detached
                )
        }) {
            if once {
                return Some(PickerEvent::Element {
                    session,
                    result: Err("The target is no longer available.".into()),
                });
            }
            self.set_mode(backend, PickerMode::Off);
            return None;
        }
        let result = match self.elements.update(backend, session, sample, now)? {
            ElementUpdate::Hover(point, hit) => {
                self.preview = hit.and_then(|hit| hit.bounds).map(|bounds| (bounds, point));
                return None;
            }
            ElementUpdate::Selected(id) => Ok(id),
            ElementUpdate::Unavailable => {
                Err("The element could not be found in the target tree.".into())
            }
        };
        Some(PickerEvent::Element { session, result })
    }
}

#[cfg(test)]
mod smoke;

fn attach_window(backend: &mut Backend, point: PickerPoint) -> Result<Session, String> {
    let target = point.target()?;
    backend.validate_target(&target)?;
    backend.attach(target)
}

struct Lookup {
    generation: Option<u64>,
    point: PickerPoint,
    clicked: bool,
    reply: mpsc::Receiver<Result<Option<PickerHit>, String>>,
}

struct Click {
    point: PickerPoint,
    expires: Instant,
    runtime_id: Option<Vec<i32>>,
}

enum ElementUpdate {
    Hover(PickerPoint, Option<PickerHit>),
    Selected(ElementId),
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
        if matches!(
            update,
            Some(ElementUpdate::Selected(_) | ElementUpdate::Unavailable)
        ) {
            return update;
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::POINT;

    #[test]
    fn click_retries_until_the_same_element_is_indexed() {
        let now = Instant::now();
        let point = PickerPoint {
            point: POINT::default(),
            window: 1,
            pid: 1,
        };
        let mut elements = ElementPicker {
            lookup: None,
            click: Some(Click {
                point,
                expires: now + PICK_TIMEOUT,
                runtime_id: None,
            }),
            next_lookup: now,
        };
        let result = |id, runtime_id| {
            let (sender, reply) = mpsc::channel();
            sender
                .send(Ok(Some(PickerHit {
                    id,
                    bounds: None,
                    runtime_id,
                })))
                .unwrap();
            Lookup {
                generation: Some(1),
                point,
                clicked: true,
                reply,
            }
        };
        elements.lookup = Some(result(None, vec![1, 2]));
        assert!(elements.take_result(1, now).is_none());
        assert_eq!(elements.next_lookup, now + RETRY_INTERVAL);
        assert_eq!(
            elements.click.as_ref().unwrap().runtime_id.as_deref(),
            Some([1, 2].as_slice())
        );

        elements.lookup = Some(result(Some(42), vec![1, 2]));
        assert!(matches!(
            elements.take_result(1, now + RETRY_INTERVAL),
            Some(ElementUpdate::Selected(42))
        ));
        assert!(elements.click.is_none());
    }
}
