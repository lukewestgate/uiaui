use super::{PATTERNS, cached_value, ui_error};
use std::cell::OnceCell;
use uiautomation::core::UICacheRequest;
use uiautomation::variants::{SafeArray, Value};
use uiautomation::{UIAutomation, UIElement};
use windows::Win32::UI::Accessibility::*;
use windows::core::{IUnknown, Interface};

pub(crate) struct Details {
    pub properties: Vec<(String, String)>,
    pub patterns: Vec<String>,
}

pub(super) struct DetailReader {
    standard: OnceCell<PropertyCache>,
}

struct PropertyCache {
    request: UICacheRequest,
    properties: Vec<Property>,
}

struct Property {
    id: UIA_PROPERTY_ID,
    name: String,
}

impl DetailReader {
    pub fn new() -> Self {
        Self {
            standard: OnceCell::new(),
        }
    }

    pub fn read(
        &self,
        client: &UIAutomation,
        element: &UIElement,
        fields: Option<&[&str]>,
    ) -> Result<Details, String> {
        if self.standard.get().is_none() {
            let _ = self.standard.set(PropertyCache::standard(client)?);
        }
        let standard = self.standard.get().unwrap();
        let raw_client: &IUIAutomation = client.as_ref();
        let wants = |property: &Property| {
            fields.is_none_or(|names| {
                names
                    .iter()
                    .any(|name| property.name.eq_ignore_ascii_case(name))
            })
        };
        let need_custom = fields.is_none_or(|names| {
            names.iter().any(|name| {
                !standard
                    .properties
                    .iter()
                    .any(|property| property.name.eq_ignore_ascii_case(name))
            })
        });
        let custom = if need_custom {
            custom_properties(raw_client, element)
        } else {
            Vec::new()
        };
        let custom: Vec<_> = custom
            .into_iter()
            .map(|id| Property::new(raw_client, id))
            .filter(wants)
            .collect();
        let mut properties_to_read: Vec<_> = standard
            .properties
            .iter()
            .filter(|property| wants(property))
            .collect();
        let request = if fields.is_some() {
            let request = client.create_cache_request().map_err(ui_error)?;
            request
                .set_tree_filter(client.create_true_condition().map_err(ui_error)?)
                .map_err(ui_error)?;
            let raw: &IUIAutomationCacheRequest = request.as_ref();
            properties_to_read.extend(&custom);
            properties_to_read.retain(|property| unsafe { raw.AddProperty(property.id) }.is_ok());
            request
        } else if custom.is_empty() {
            standard.request.clone()
        } else {
            let raw: &IUIAutomationCacheRequest = standard.request.as_ref();
            let copy = unsafe { raw.Clone() }.map_err(|error| error.to_string())?;
            properties_to_read.extend(
                custom
                    .iter()
                    .filter(|property| unsafe { copy.AddProperty(property.id) }.is_ok()),
            );
            UICacheRequest::from(copy)
        };
        if properties_to_read.is_empty() {
            return Ok(Details {
                properties: Vec::new(),
                patterns: Vec::new(),
            });
        }
        let cached = element.build_updated_cache(&request).map_err(ui_error)?;
        let reserved =
            unsafe { raw_client.ReservedNotSupportedValue() }.map_err(|error| error.to_string())?;
        let mut properties = Vec::new();
        let mut patterns = Vec::new();
        for property in properties_to_read {
            let id = property.id;
            if [
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ControlTypePropertyId,
            ]
            .contains(&id)
            {
                continue;
            }
            let value = cached_value(&cached, id);
            if fields.is_none()
                && let Some((name, _)) = PATTERNS.iter().find(|(_, pattern)| *pattern == id)
            {
                if matches!(value, Ok(Value::BOOL(true))) {
                    patterns.push((*name).to_owned());
                }
                continue;
            }
            let text = match value {
                Ok(value) => property_text(id, value, &reserved),
                Err(error) => Some(format!("Unavailable ({error})")),
            };
            if let Some(text) = text {
                properties.push((property.name.clone(), text));
            }
        }
        patterns.sort_unstable();
        Ok(Details {
            properties,
            patterns,
        })
    }
}

impl PropertyCache {
    fn standard(client: &UIAutomation) -> Result<Self, String> {
        let request = client.create_cache_request().map_err(ui_error)?;
        request
            .set_tree_filter(client.create_true_condition().map_err(ui_error)?)
            .map_err(ui_error)?;
        let raw_client: &IUIAutomation = client.as_ref();
        let raw_cache: &IUIAutomationCacheRequest = request.as_ref();
        // The Windows SDK allocates this contiguous range to standard UIA properties.
        let properties = (UIA_RuntimeIdPropertyId.0..=UIA_IsDialogPropertyId.0)
            .map(UIA_PROPERTY_ID)
            .filter(|&id| unsafe { raw_cache.AddProperty(id) }.is_ok())
            .map(|id| Property::new(raw_client, id))
            .collect();
        Ok(Self {
            request,
            properties,
        })
    }
}

impl Property {
    fn new(client: &IUIAutomation, id: UIA_PROPERTY_ID) -> Self {
        let name = unsafe { client.GetPropertyProgrammaticName(id) }
            .ok()
            .filter(|name| !name.is_empty())
            .map_or_else(|| format!("Property {}", id.0), |name| name.to_string());
        Self { id, name }
    }
}

fn custom_properties(client: &IUIAutomation, element: &UIElement) -> Vec<UIA_PROPERTY_ID> {
    let mut ids = std::ptr::null_mut();
    let mut names = std::ptr::null_mut();
    let element: &IUIAutomationElement = element.as_ref();
    let result =
        unsafe { client.PollForPotentialSupportedProperties(element, &mut ids, &mut names) };
    let ids = SafeArray::from(ids);
    let _names = SafeArray::from(names);
    if result.is_err() || ids.is_null() {
        return Vec::new();
    }
    let Ok::<Vec<i32>, _>(mut ids) = (&ids).try_into() else {
        return Vec::new();
    };
    ids.retain(|id| *id > UIA_IsDialogPropertyId.0);
    ids.sort_unstable();
    ids.dedup();
    ids.into_iter().map(UIA_PROPERTY_ID).collect()
}

fn property_text(id: UIA_PROPERTY_ID, value: Value, reserved: &IUnknown) -> Option<String> {
    Some(match value {
        Value::EMPTY | Value::NULL | Value::VOID => return None,
        Value::UNKNOWN(object) if &object == reserved => return None,
        Value::UNKNOWN(object) => relation_text(&object),
        Value::STRING(value) => value,
        Value::BOOL(value) => value.to_string(),
        Value::I1(value) => value.to_string(),
        Value::I2(value) => value.to_string(),
        Value::I4(value) if id == UIA_NativeWindowHandlePropertyId => {
            format!("0x{:X}", value as u32)
        }
        Value::I4(value) | Value::INT(value) => value.to_string(),
        Value::I8(value) => value.to_string(),
        Value::UI1(value) => value.to_string(),
        Value::UI2(value) => value.to_string(),
        Value::UI4(value) | Value::UINT(value) => value.to_string(),
        Value::UI8(value) => value.to_string(),
        Value::R4(value) => value.to_string(),
        Value::R8(value) => value.to_string(),
        Value::ArrayBool(values) => format!("{values:?}"),
        Value::ArrayI2(values) => format!("{values:?}"),
        Value::ArrayI4(values) => format!("{values:?}"),
        Value::ArrayI8(values) => format!("{values:?}"),
        Value::ArrayUI2(values) => format!("{values:?}"),
        Value::ArrayUI4(values) => format!("{values:?}"),
        Value::ArrayUI8(values) => format!("{values:?}"),
        Value::ArrayString(values) => format!("{values:?}"),
        Value::ArrayR8(values) => match values.as_slice() {
            [x, y, width, height] if id == UIA_BoundingRectanglePropertyId => {
                format!("x={x}, y={y}, width={width}, height={height}")
            }
            [x, y] if id == UIA_ClickablePointPropertyId => format!("x={x}, y={y}"),
            _ => format!("{values:?}"),
        },
        Value::DISPATCH(object) => object
            .cast::<IUnknown>()
            .ok()
            .map_or_else(|| "COM object".into(), |object| relation_text(&object)),
        Value::SAFEARRAY(_) => "Automation array".into(),
        other => other.to_string(),
    })
}

fn relation_text(object: &IUnknown) -> String {
    if let Ok(element) = object.cast::<IUIAutomationElement>() {
        return element_text(&element);
    }
    if let Ok(array) = object.cast::<IUIAutomationElementArray>() {
        if let Ok(count) = unsafe { array.Length() } {
            let entries = (0..count)
                .map(|i| {
                    unsafe { array.GetElement(i) }
                        .map_or_else(|_| "Unavailable".into(), |element| element_text(&element))
                })
                .collect::<Vec<_>>();
            return format!("[{}]", entries.join(", "));
        }
        return "Unavailable element references".into();
    }
    "COM object".into()
}

fn element_text(element: &IUIAutomationElement) -> String {
    let name = unsafe { element.CurrentName() }.unwrap_or_default();
    let id = unsafe { element.CurrentAutomationId() }.unwrap_or_default();
    if id.is_empty() {
        if name.is_empty() {
            "Element".into()
        } else {
            format!("{:?}", name.to_string())
        }
    } else {
        format!("{:?} (AutomationId={:?})", name.to_string(), id.to_string())
    }
}
