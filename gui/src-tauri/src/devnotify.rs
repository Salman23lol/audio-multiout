//! Hearing about audio devices from Windows the moment they change.
//!
//! Polling every few seconds missed the point: at boot, endpoints come and go
//! several times in the first minute, and a USB or Bluetooth headset can be
//! reset by its driver at any time. Windows announces all of that through
//! `IMMNotificationClient`; this registers one and turns each callback into a
//! wake-up for the supervisor.
//!
//! The callbacks run on a Windows thread pool thread and must return quickly,
//! so they only send on a channel — the supervisor does the work.

use std::sync::mpsc::Sender;

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{
    DEVICE_STATE, EDataFlow, ERole, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::core::{PCWSTR, implement};

#[implement(IMMNotificationClient)]
struct Client {
    tx: Sender<crate::supervisor::Wake>,
}

impl Client {
    fn wake(&self, why: String) {
        let _ = self.tx.send(crate::supervisor::Wake::Devices(why));
    }
}

fn text(p: &PCWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { p.to_string().unwrap_or_default() }
}

#[allow(non_snake_case)]
impl IMMNotificationClient_Impl for Client_Impl {
    fn OnDeviceStateChanged(&self, id: &PCWSTR, state: DEVICE_STATE) -> windows::core::Result<()> {
        self.wake(format!("device {} is now state {}", text(id), state.0));
        Ok(())
    }

    fn OnDeviceAdded(&self, id: &PCWSTR) -> windows::core::Result<()> {
        self.wake(format!("device added: {}", text(id)));
        Ok(())
    }

    fn OnDeviceRemoved(&self, id: &PCWSTR) -> windows::core::Result<()> {
        self.wake(format!("device removed: {}", text(id)));
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        _role: ERole,
        id: &PCWSTR,
    ) -> windows::core::Result<()> {
        if flow == eRender {
            self.wake(format!("default output changed: {}", text(id)));
        }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _id: &PCWSTR, _key: &PROPERTYKEY) -> windows::core::Result<()> {
        // Fires constantly (volume, formats); not a reason to re-plan.
        Ok(())
    }
}

/// Keeps the registration alive. Dropping it unregisters.
pub struct Registration {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl Drop for Registration {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .enumerator
                .UnregisterEndpointNotificationCallback(&self.client);
        }
    }
}

// Both are free-threaded COM objects under the MTA.
unsafe impl Send for Registration {}

pub fn register(tx: Sender<crate::supervisor::Wake>) -> Result<Registration, String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("opening the device enumerator: {e}"))?;
        let client: IMMNotificationClient = Client { tx }.into();
        enumerator
            .RegisterEndpointNotificationCallback(&client)
            .map_err(|e| format!("registering for device changes: {e}"))?;
        Ok(Registration { enumerator, client })
    }
}
