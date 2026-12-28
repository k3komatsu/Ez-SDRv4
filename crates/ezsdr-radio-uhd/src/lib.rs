//! Ez-SDR v4 Module `ezsdr.radio.uhd` 0.4.0 (design/18-uhd-radio.md): a Radio
//! Provider and a device-paced Time Authority for the USRP X3xx devices of one binding per Run, on UHD's own
//! C API. Everything but [`open`]'s device runs on [`FakeDevice`] without hardware.
#![deny(unsafe_code)]
#![warn(missing_docs)]

mod authority;
pub mod bundle;
pub mod device;
pub mod host;
pub mod profile;
mod provider;
pub mod replay;
mod set_time;
#[cfg(feature = "uhd")]
#[allow(unsafe_code)]
mod uhd;

use std::sync::Arc;

use ezsdr_kernel::hash::ContentHash;
use ezsdr_kernel::id::ModuleId;
use ezsdr_kernel::module_api::{Factories, KERNEL_API, ModuleDescriptor, ModuleRef, Role, Version, VersionReq, VocabularyRequirement};
use ezsdr_kernel::spec::Namespace;

pub use authority::{DeviceAuthority, REFERENCE_DID_NOT_LOCK};
pub use bundle::{Bundle, TimeSetting, mark_if_lost};
pub use device::{
    Applied, Device, DeviceError, Dir, FakeConfig, FakeDevice, FakeFault, FakeReplayConfig, Iq, LeftPlaying, LeftRecording, RxRecv, SendRecord, Settings, TxCode, TxReport, cf32_from_iq, decimation,
    from_time_spec, iq_from_cf32, to_time_spec,
};
pub use host::{ClockMode, Driver, HostClock};
pub use provider::{
    OneDevice, UhdRadio, at_device, check_binding, check_rf_envelope, check_selector, check_simulation, devices, distinct_serials, identify, layout, open_args, record_rows_per_kind, tx_booked_bytes,
};
pub use set_time::TimeCheck;
/// UHD's own calls for the C API tests and the bench (feature `uhd`, UR-3).
#[cfg(feature = "uhd")]
pub use uhd::{
    UhdDevice, find as uhd_find, kept_count as uhd_kept_count, replay_live_handles as uhd_replay_live_handles, streamer_lifecycle as uhd_streamer_lifecycle, struct_sizes as uhd_struct_sizes,
    subdev_spec_lifecycle as uhd_subdev_spec_lifecycle,
};

/// `ezsdr.radio.uhd` 0.4.0 (UR-1).
pub fn module_ref() -> ModuleRef {
    ModuleRef { id: ModuleId::parse("ezsdr.radio.uhd").expect("a valid Module id"), version: Version::new(0, 4, 0) }
}

/// The block index a first raw tick at `offset` root ticks from the stream's origin is published at, on a lattice of `n` root ticks per sample: the nearest sample (UR-17, UR-18). The one place the rule is written: uhd-rx and the S9 bench tool both call it.
pub fn lattice_index(offset: i64, n: i64) -> i64 {
    (offset + n / 2).div_euclid(n)
}

/// The Module descriptor: one Module, the Provider and the Authority roles (UR-1).
pub fn descriptor() -> ModuleDescriptor {
    let module = module_ref();
    ModuleDescriptor {
        id: module.id,
        version: module.version,
        kernel_api: KERNEL_API,
        roles: vec![Role::Provider, Role::Authority],
        vocabularies: vec![VocabularyRequirement { id: Namespace::parse(ezsdr_radio::VOCABULARY).expect("the radio namespace"), req: VersionReq(Version::new(2, 0, 0)) }],
        impl_hash: Some(ContentHash::of_bytes(b"ezsdr.radio.uhd 0.4.0")),
    }
}

/// The roles a runtime registers the descriptor with (UR-1).
pub fn factories() -> Factories {
    Factories { provider: true, authority: true, ..Factories::default() }
}

/// Opens the device UHD's device string `args` names (UR-4). It never returns a
/// [`FakeDevice`], whatever `args` says (GZ-9).
pub fn open(args: &str) -> Result<Arc<dyn Device>, DeviceError> {
    #[cfg(feature = "uhd")]
    {
        uhd::UhdDevice::open(args).map(|device| Arc::new(device) as Arc<dyn Device>)
    }
    #[cfg(not(feature = "uhd"))]
    {
        let _ = args;
        Err(DeviceError::failed("ezsdr.radio.uhd: built without UHD (feature `uhd`)"))
    }
}

/// The devices UHD finds for the device string `args` (UR-4), each as UHD's `key=value,…` string; [`identify`] reads them. A build without the feature refuses as [`open`] does.
#[cfg_attr(not(feature = "uhd"), allow(unused_variables))]
pub fn find(args: &str) -> Result<Vec<String>, String> {
    #[cfg(feature = "uhd")]
    {
        uhd::find(args).map_err(|error| error.message)
    }
    #[cfg(not(feature = "uhd"))]
    {
        Err("ezsdr.radio.uhd: built without UHD (feature `uhd`)".to_owned())
    }
}
