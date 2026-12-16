use std::{
    os::fd::BorrowedFd,
    sync::{Arc, Mutex},
};

use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, event_created_child,
    protocol::{wl_registry::WlRegistry, wl_seat::WlSeat},
};

use super::{super::history::OfferTypes, MAX_TRANSFERS, State, UTF8_MIME, UTF8_STRING};

mod ext {
    pub(super) use wayland_protocols::ext::data_control::v1::client::{
        ext_data_control_device_v1 as device, ext_data_control_manager_v1 as manager,
        ext_data_control_offer_v1 as offer, ext_data_control_source_v1 as source,
    };
    pub(super) type Manager = manager::ExtDataControlManagerV1;
    pub(super) type Device = device::ExtDataControlDeviceV1;
    pub(super) type Offer = offer::ExtDataControlOfferV1;
    pub(super) type Source = source::ExtDataControlSourceV1;
}

mod wlr {
    pub(super) use wayland_protocols_wlr::data_control::v1::client::{
        zwlr_data_control_device_v1 as device, zwlr_data_control_manager_v1 as manager,
        zwlr_data_control_offer_v1 as offer, zwlr_data_control_source_v1 as source,
    };
    pub(super) type Manager = manager::ZwlrDataControlManagerV1;
    pub(super) type Device = device::ZwlrDataControlDeviceV1;
    pub(super) type Offer = offer::ZwlrDataControlOfferV1;
    pub(super) type Source = source::ZwlrDataControlSourceV1;
}

pub(super) enum Manager {
    Ext(ext::Manager),
    Wlr(wlr::Manager),
}

#[derive(PartialEq, Eq)]
pub(super) enum Device {
    Ext(ext::Device),
    Wlr(wlr::Device),
}

pub(super) enum Offer {
    Ext(ext::Offer),
    Wlr(wlr::Offer),
}

#[derive(PartialEq, Eq)]
pub(super) enum SourceHandle {
    Ext(ext::Source),
    Wlr(wlr::Source),
}

impl Manager {
    pub fn ext(registry: &WlRegistry, name: u32, queue: &QueueHandle<State>) -> Self {
        Self::Ext(registry.bind(name, 1, queue, ()))
    }

    pub fn wlr(registry: &WlRegistry, name: u32, version: u32, queue: &QueueHandle<State>) -> Self {
        Self::Wlr(registry.bind(name, version.min(2), queue, ()))
    }

    pub fn device(&self, seat: &WlSeat, queue: &QueueHandle<State>) -> Device {
        match self {
            Self::Ext(manager) => Device::Ext(manager.get_data_device(seat, queue, ())),
            Self::Wlr(manager) => Device::Wlr(manager.get_data_device(seat, queue, ())),
        }
    }

    pub fn source(&self, queue: &QueueHandle<State>, data: Arc<str>) -> SourceHandle {
        match self {
            Self::Ext(manager) => SourceHandle::Ext(manager.create_data_source(queue, data)),
            Self::Wlr(manager) => SourceHandle::Wlr(manager.create_data_source(queue, data)),
        }
    }
}

impl Device {
    pub fn set_selection(&self, source: &SourceHandle) {
        match (self, source) {
            (Self::Ext(device), SourceHandle::Ext(source)) => device.set_selection(Some(source)),
            (Self::Wlr(device), SourceHandle::Wlr(source)) => device.set_selection(Some(source)),
            _ => {}
        }
    }
}

impl Offer {
    pub fn receive(&self, mime: &str, fd: BorrowedFd<'_>) {
        match self {
            Self::Ext(offer) => offer.receive(mime.to_owned(), fd),
            Self::Wlr(offer) => offer.receive(mime.to_owned(), fd),
        }
    }

    pub fn mime(&self) -> Option<String> {
        let types = match self {
            Self::Ext(offer) => offer.data::<Mutex<OfferTypes>>(),
            Self::Wlr(offer) => offer.data::<Mutex<OfferTypes>>(),
        }?;
        types.lock().ok()?.allowed().map(str::to_owned)
    }
}

impl SourceHandle {
    pub fn offer(&self, mime: &str) {
        match self {
            Self::Ext(source) => source.offer(mime.to_owned()),
            Self::Wlr(source) => source.offer(mime.to_owned()),
        }
    }
}

macro_rules! impl_destroy {
    ($($name:ident),*) => {$(
        impl $name {
            pub fn destroy(&self) {
                match self {
                    Self::Ext(object) => object.destroy(),
                    Self::Wlr(object) => object.destroy(),
                }
            }
        }
    )*};
}
impl_destroy!(Manager, Device, Offer, SourceHandle);

// These protocols carry the same clipboard events. Keep their wire adapters identical so
// filtering, privacy policy and transfer lifetime do not depend on the compositor.
macro_rules! dispatch_protocol {
    ($protocol:ident, $variant:ident) => {
        impl Dispatch<$protocol::Manager, ()> for State {
            fn event(
                _: &mut Self, _: &$protocol::Manager, _: $protocol::manager::Event,
                _: &(), _: &Connection, _: &QueueHandle<Self>,
            ) {}
        }

        impl Dispatch<$protocol::Device, ()> for State {
            fn event(
                state: &mut Self, proxy: &$protocol::Device, event: $protocol::device::Event,
                _: &(), _: &Connection, _: &QueueHandle<Self>,
            ) {
                use $protocol::device::Event;
                if state.device.as_ref().map(|(_, device)| device) != Some(&Device::$variant(proxy.clone())) {
                    if let Event::DataOffer { id } = event { id.destroy(); }
                    return;
                }
                match event {
                    Event::DataOffer { id } => {
                        if let Some(offer) = state.next_offer.replace(Offer::$variant(id)) {
                            offer.destroy();
                        }
                    }
                    Event::Selection { id } => state.regular_selection(id.map(Offer::$variant)),
                    Event::PrimarySelection { id: Some(offer) } => {
                        state.next_offer.take();
                        offer.destroy();
                    }
                    Event::Finished => state.release_device(),
                    _ => {}
                }
                state.dirty = true;
            }

            event_created_child!(State, $protocol::Device, [
                $protocol::device::EVT_DATA_OFFER_OPCODE => ($protocol::Offer, Mutex::new(OfferTypes::default()))
            ]);
        }

        impl Dispatch<$protocol::Offer, Mutex<OfferTypes>> for State {
            fn event(
                _: &mut Self, _: &$protocol::Offer, event: $protocol::offer::Event,
                types: &Mutex<OfferTypes>, _: &Connection, _: &QueueHandle<Self>,
            ) {
                if let $protocol::offer::Event::Offer { mime_type } = event
                    && let Ok(mut types) = types.lock()
                {
                    types.add(&mime_type);
                }
            }
        }

        impl Dispatch<$protocol::Source, Arc<str>> for State {
            fn event(
                state: &mut Self, proxy: &$protocol::Source, event: $protocol::source::Event,
                data: &Arc<str>, _: &Connection, _: &QueueHandle<Self>,
            ) {
                use $protocol::source::Event;
                match event {
                    Event::Send { mime_type, fd } if state.outgoing.len() < MAX_TRANSFERS
                        && matches!(mime_type.as_str(), UTF8_MIME | "text/plain" | UTF8_STRING) =>
                    {
                        state.outgoing.push((fd, Arc::clone(data)));
                    }
                    Event::Cancelled if state.own_source.as_ref()
                        .is_some_and(|current| current.handle == SourceHandle::$variant(proxy.clone())) =>
                    {
                        state.own_source.take();
                    }
                    _ => {}
                }
                state.dirty = true;
            }
        }
    };
}
dispatch_protocol!(ext, Ext);
dispatch_protocol!(wlr, Wlr);
