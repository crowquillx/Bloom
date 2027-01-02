//! Exclusive-mode format queries and change notifications from Windows' audio API.

use bloom_models::AudioOutputCapabilities;
use windows::Win32::Foundation::{PROPERTYKEY, S_OK};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_EXCLUSIVE, DEVICE_STATE, DEVICE_STATE_ACTIVE, EDataFlow, ERole, IAudioClient, IMMDevice, IMMDeviceEnumerator, IMMNotificationClient,
    IMMNotificationClient_Impl, MMDeviceEnumerator, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eMultimedia, eRender,
};
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize};
use windows_core::{GUID, HSTRING, PCWSTR, implement};

use super::endpoint::{id_matches, wasapi_id};

const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;

// Speaker masks from ksmedia.h.
const STEREO: u32 = 0x3;
const SURROUND_5_1_BACK: u32 = 0x3f;
const SURROUND_5_1_SIDE: u32 = 0x60f;
const SURROUND_7_1: u32 = 0x63f;

const PCM: GUID = subtype(0x0001, 0x0000);

const fn subtype(format: u32, family: u16) -> GUID { GUID::from_values(format, family, 0x0010, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]) }

struct Format { rate: u32, channels: u16, mask: u32, container_bits: u16, valid_bits: u16, subtype: GUID }

/// The carriers of encoded audio, as IEC 61937 packs them.
const CARRIERS: [(&str, u32, u16, u32, GUID); 5] = [
    ("ac3", 48_000, 2, STEREO, subtype(0x0092, 0x0000)),
    ("dts", 48_000, 2, STEREO, subtype(0x0008, 0x0000)),
    ("eac3", 192_000, 2, STEREO, subtype(0x000a, 0x0cea)),
    ("truehd", 192_000, 8, SURROUND_7_1, subtype(0x000c, 0x0cea)),
    ("dts-hd", 192_000, 8, SURROUND_7_1, subtype(0x000b, 0x0cea)),
];

const LAYOUTS: [(&str, u16, u32); 4] =
    [("stereo", 2, STEREO), ("5.1", 6, SURROUND_5_1_BACK), ("5.1(side)", 6, SURROUND_5_1_SIDE), ("7.1", 8, SURROUND_7_1)];
const PCM_RATES: [u32; 3] = [48_000, 96_000, 192_000];
/// Container and valid bits.
const PCM_SAMPLES: [(u16, u16); 3] = [(32, 24), (32, 32), (16, 16)];

/// Keeps COM initialized on this thread.
struct Apartment;

impl Apartment {
    fn enter() -> Option<Self> {
        // SAFETY: balanced by `drop` on the same thread.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok().then_some(Self)
    }
}

impl Drop for Apartment {
    // SAFETY: `enter` succeeded on this thread.
    fn drop(&mut self) { unsafe { CoUninitialize() } }
}

// SAFETY, for this file: COM is initialized while any interface exists, pointers passed to calls
// are valid for the call, and strings COM allocated are freed once.

fn enumerator() -> windows_core::Result<IMMDeviceEnumerator> { unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } }

pub(super) fn probe(device: &str) -> AudioOutputCapabilities {
    let mut result = AudioOutputCapabilities { device: device.to_owned(), ..Default::default() };
    let Some(_apartment) = Apartment::enter() else { return result };
    let Ok(enumerator) = enumerator() else { return result };
    let Some((endpoint, id)) = resolve(&enumerator, wasapi_id(device)) else { result.endpoint_available = false; return result };
    result.endpoint_id = id;
    if !unsafe { endpoint.GetState() }.is_ok_and(|state| state.0 & DEVICE_STATE_ACTIVE.0 != 0) { result.endpoint_available = false; return result; }
    let Ok(client) = (unsafe { endpoint.Activate::<IAudioClient>(CLSCTX_ALL, None) }) else { return result };

    result.evidence = "wasapi-exclusive-format-query".into();
    result.passthrough_codecs = CARRIERS.iter().filter(|(_, rate, channels, mask, subtype)| {
        supports(&client, &Format { rate: *rate, channels: *channels, mask: *mask, container_bits: 16, valid_bits: 16, subtype: *subtype })
    }).map(|(codec, ..)| (*codec).to_owned()).collect();
    result.pcm_layouts = LAYOUTS.iter().filter(|(_, channels, mask)| {
        PCM_RATES.iter().any(|rate| PCM_SAMPLES.iter().any(|(container_bits, valid_bits)| {
            supports(&client, &Format { rate: *rate, channels: *channels, mask: *mask, container_bits: *container_bits, valid_bits: *valid_bits, subtype: PCM })
        }))
    }).map(|(layout, ..)| (*layout).to_owned()).collect();
    result
}

fn endpoint_id(endpoint: &IMMDevice) -> Option<String> {
    unsafe {
        let raw = endpoint.GetId().ok()?;
        let id = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        id.filter(|id| !id.is_empty())
    }
}

/// `None` asks for the default endpoint.
fn resolve(enumerator: &IMMDeviceEnumerator, wanted: Option<&str>) -> Option<(IMMDevice, String)> {
    let with_id = |endpoint: IMMDevice| { let id = endpoint_id(&endpoint).unwrap_or_default(); (endpoint, id) };
    let Some(wanted) = wanted else { return unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.ok().map(with_id) };
    if wanted.is_empty() { return None; }
    if let Ok(endpoint) = unsafe { enumerator.GetDevice(&HSTRING::from(wanted)) } { return Some(with_id(endpoint)); }
    let endpoints = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }.ok()?;
    let count = unsafe { endpoints.GetCount() }.ok()?;
    let mut matches = (0..count).filter_map(|index| {
        let endpoint = unsafe { endpoints.Item(index) }.ok()?;
        let id = endpoint_id(&endpoint).filter(|id| id_matches(wanted, id))?;
        Some((endpoint, id))
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

fn supports(client: &IAudioClient, format: &Format) -> bool {
    let frame = format.channels * (format.container_bits / 8);
    let wave = WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE,
            nChannels: format.channels,
            nSamplesPerSec: format.rate,
            nAvgBytesPerSec: format.rate * u32::from(frame),
            nBlockAlign: frame,
            wBitsPerSample: format.container_bits,
            cbSize: (size_of::<WAVEFORMATEXTENSIBLE>() - size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 { wValidBitsPerSample: format.valid_bits },
        dwChannelMask: format.mask,
        SubFormat: format.subtype,
    };
    unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, (&raw const wave).cast(), None) == S_OK }
}

#[implement(IMMNotificationClient)]
struct Listener(Box<dyn Fn() + Send + Sync>);

impl IMMNotificationClient_Impl for Listener_Impl {
    fn OnDeviceStateChanged(&self, _: &PCWSTR, _: DEVICE_STATE) -> windows_core::Result<()> { (self.0)(); Ok(()) }
    fn OnDeviceAdded(&self, _: &PCWSTR) -> windows_core::Result<()> { (self.0)(); Ok(()) }
    fn OnDeviceRemoved(&self, _: &PCWSTR) -> windows_core::Result<()> { (self.0)(); Ok(()) }

    fn OnDefaultDeviceChanged(&self, flow: EDataFlow, _: ERole, _: &PCWSTR) -> windows_core::Result<()> {
        if flow == eRender { (self.0)(); }
        Ok(())
    }

    fn OnPropertyValueChanged(&self, _: &PCWSTR, _: &PROPERTYKEY) -> windows_core::Result<()> { Ok(()) }
}

/// Calls `changed` from Windows' threads until `wait` returns.
pub(super) fn listen(changed: impl Fn() + Send + Sync + 'static, wait: impl FnOnce()) -> windows_core::Result<()> {
    let Some(_apartment) = Apartment::enter() else { return Ok(()) };
    let enumerator = enumerator()?;
    let listener: IMMNotificationClient = Listener(Box::new(changed)).into();
    unsafe {
        enumerator.RegisterEndpointNotificationCallback(&listener)?;
        wait();
        enumerator.UnregisterEndpointNotificationCallback(&listener)
    }
}
