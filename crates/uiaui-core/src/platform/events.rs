use super::{Automation, ui_error};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use uiautomation::core::UICacheRequest;
use uiautomation::events::{
    CustomPropertyChangedEventHandler, CustomStructureChangedEventHandler,
    UIPropertyChangedEventHandler, UIStructureChangeEventHandler,
};
use uiautomation::types::{StructureChangeType, TreeScope, UIProperty};
use uiautomation::variants::{Value, Variant};
use uiautomation::{UIAutomation, UIElement};

const EVENTS_PER_WINDOW: usize = 128;

pub(crate) struct Hint {
    pub runtime: Vec<i32>,
    pub parent: bool,
}

#[derive(Clone)]
struct Sink {
    sender: mpsc::SyncSender<Hint>,
    overflow: Arc<AtomicBool>,
}

impl Sink {
    fn record(&self, sender: &UIElement, parent: bool) {
        let runtime = cached_runtime(sender);
        if self.sender.try_send(Hint { runtime, parent }).is_err() {
            self.overflow.store(true, Ordering::Relaxed);
        }
    }
}

impl CustomPropertyChangedEventHandler for Sink {
    fn handle(&self, sender: &UIElement, _: UIProperty, _: Variant) -> uiautomation::Result<()> {
        self.record(sender, false);
        Ok(())
    }
}

impl CustomStructureChangedEventHandler for Sink {
    fn handle(
        &self,
        sender: &UIElement,
        change: StructureChangeType,
        _: Option<&[i32]>,
    ) -> uiautomation::Result<()> {
        // ChildAdded's sender is the new child. ChildRemoved's sender is its former parent.
        self.record(sender, change == StructureChangeType::ChildAdded);
        Ok(())
    }
}

pub(crate) fn cached_runtime(node: &UIElement) -> Vec<i32> {
    match node
        .get_cached_property_value(UIProperty::RuntimeId)
        .and_then(|value| value.get_value())
    {
        Ok(Value::ArrayI4(runtime)) => runtime,
        _ => Vec::new(),
    }
}

pub(super) fn event_cache(client: &UIAutomation) -> Result<UICacheRequest, String> {
    let cache = client.create_cache_request().map_err(ui_error)?;
    cache
        .add_property(UIProperty::RuntimeId)
        .map_err(ui_error)?;
    cache
        .set_tree_filter(client.create_true_condition().map_err(ui_error)?)
        .map_err(ui_error)?;
    Ok(cache)
}

pub(crate) struct Subscription {
    client: UIAutomation,
    root: UIElement,
    receiver: mpsc::Receiver<Hint>,
    sink: Sink,
    structure: Option<UIStructureChangeEventHandler>,
    property: Option<UIPropertyChangedEventHandler>,
}

impl Subscription {
    pub fn new(automation: &Automation, root: UIElement) -> Self {
        let (sender, receiver) = mpsc::sync_channel(EVENTS_PER_WINDOW);
        Self {
            client: automation.client.clone(),
            root,
            receiver,
            sink: Sink {
                sender,
                overflow: Arc::new(AtomicBool::new(false)),
            },
            structure: None,
            property: None,
        }
    }

    pub fn register(&mut self, automation: &Automation) -> Vec<String> {
        let mut errors = Vec::new();
        if self.structure.is_none() {
            let handler = UIStructureChangeEventHandler::from(self.sink.clone());
            match self.client.add_structure_changed_event_handler(
                &self.root,
                TreeScope::Subtree,
                Some(&automation.events),
                &handler,
            ) {
                Ok(()) => self.structure = Some(handler),
                Err(error) => {
                    errors.push(format!("Structure event registration: {}", ui_error(error)))
                }
            }
        }
        if self.property.is_none() {
            let handler = UIPropertyChangedEventHandler::from(self.sink.clone());
            match self.client.add_property_changed_event_handler(
                &self.root,
                TreeScope::Subtree,
                Some(&automation.events),
                &handler,
                &[
                    UIProperty::Name,
                    UIProperty::AutomationId,
                    UIProperty::IsOffscreen,
                ],
            ) {
                Ok(()) => self.property = Some(handler),
                Err(error) => {
                    errors.push(format!("Property event registration: {}", ui_error(error)))
                }
            }
        }
        errors
    }

    pub(crate) fn drain(&self) -> (bool, impl Iterator<Item = Hint> + '_) {
        (
            self.sink.overflow.swap(false, Ordering::Relaxed),
            self.receiver.try_iter().take(EVENTS_PER_WINDOW),
        )
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(handler) = &self.structure {
            let _ = self
                .client
                .remove_structure_changed_event_handler(&self.root, handler);
        }
        if let Some(handler) = &self.property {
            let _ = self
                .client
                .remove_property_changed_event_handler(&self.root, handler);
        }
    }
}
