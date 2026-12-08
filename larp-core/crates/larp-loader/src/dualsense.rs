//! DualSense output (`VICTORY_DUALSENSE=1`): the console build's light bar
//! colours and adaptive trigger effects, written straight to the controller.
//!
//! The controller is found through Win32 HID (SetupAPI device interfaces,
//! vendor `0x054C`, product `0x0CE6` or `0x0DF2`) and opened for writing;
//! output reports go out with `WriteFile` (USB report 0x02, or Bluetooth
//! report 0x31 with its CRC). The transport is read from the output report
//! length the HID driver reports (64 bytes USB, 78 Bluetooth). Only the
//! trigger and light bar fields are flagged as valid in our reports, so rumble
//! keeps coming through the usual XInput path.
//!
//! The trigger effect encodings are the controller's own (as documented by
//! Nielk1's TriggerEffectGenerator).

use std::sync::{Condvar, Mutex};

/// A trigger effect, as the title describes it (the PS5 build's modes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    Off,
    /// Resistance from `position` (0-9) on, `strength` 1-8.
    Feedback {
        position: u8,
        strength: u8,
    },
    /// Resistance between `start` (2-7) and `end` (start+1..=8) that gives way.
    Weapon {
        start: u8,
        end: u8,
        strength: u8,
    },
    /// Vibration from `position` (0-9) on.
    Vibration {
        position: u8,
        amplitude: u8,
        frequency: u8,
    },
    /// Resistance per zone, 0-8 each.
    MultiFeedback([u8; 10]),
    /// Resistance rising (or falling) from `start` to `end`.
    Slope {
        start: u8,
        end: u8,
        start_strength: u8,
        end_strength: u8,
    },
}

/// The controller's 11 bytes for `effect`.
pub fn encode(effect: Trigger) -> [u8; 11] {
    let mut out = [0u8; 11];
    let zones = |out: &mut [u8; 11], mode: u8, strengths: &[u8; 10]| {
        let (mut active, mut force) = (0u16, 0u32);
        for (i, &s) in strengths.iter().enumerate() {
            if s > 0 {
                active |= 1 << i;
                force |= u32::from((s.min(8) - 1) & 7) << (3 * i);
            }
        }
        if active == 0 {
            out[0] = 0x05;
            return;
        }
        out[0] = mode;
        out[1..3].copy_from_slice(&active.to_le_bytes());
        out[3..7].copy_from_slice(&force.to_le_bytes());
    };
    match effect {
        Trigger::Off => out[0] = 0x05,
        Trigger::Feedback { position, strength } => {
            let mut s = [0u8; 10];
            for z in s.iter_mut().skip(usize::from(position.min(9))) {
                *z = strength;
            }
            zones(&mut out, 0x21, &s);
        }
        Trigger::Weapon {
            start,
            end,
            strength,
        } => {
            let (start, end) = (start.clamp(2, 7), end.clamp(start.clamp(2, 7) + 1, 8));
            if strength == 0 {
                out[0] = 0x05;
            } else {
                let mask: u16 = (1 << start) | (1 << end);
                out[0] = 0x25;
                out[1..3].copy_from_slice(&mask.to_le_bytes());
                out[3] = (strength.min(8) - 1) & 7;
            }
        }
        Trigger::Vibration {
            position,
            amplitude,
            frequency,
        } => {
            let mut s = [0u8; 10];
            for z in s.iter_mut().skip(usize::from(position.min(9))) {
                *z = amplitude;
            }
            if frequency == 0 {
                out[0] = 0x05;
            } else {
                zones(&mut out, 0x26, &s);
                if out[0] == 0x26 {
                    out[9] = frequency;
                }
            }
        }
        Trigger::MultiFeedback(s) => zones(&mut out, 0x21, &s),
        Trigger::Slope {
            start,
            end,
            start_strength,
            end_strength,
        } => {
            let (start, end) = (start.min(8), end.clamp(start.min(8) + 1, 9));
            let slope =
                (f32::from(end_strength) - f32::from(start_strength)) / f32::from(end - start);
            let mut s = [0u8; 10];
            for (i, z) in s.iter_mut().enumerate() {
                let i = i as u8;
                if i >= start {
                    *z = if i <= end {
                        (f32::from(start_strength) + slope * f32::from(i - start)).round() as u8
                    } else {
                        end_strength
                    };
                }
            }
            zones(&mut out, 0x21, &s);
        }
    }
    out
}

/// What the controller should show; `None` where the title has not said.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Output {
    /// Left (L2) and right (R2).
    pub triggers: [Option<Trigger>; 2],
    pub light_bar: Option<[u8; 3]>,
}

/// The light bar's colour after a reset: the system's player one blue.
pub const LIGHT_BAR_DEFAULT: [u8; 3] = [0, 0, 64];

/// The common part of an output report (after the report id, and for
/// Bluetooth after its two tag bytes): 47 bytes.
fn common(out: &Output) -> [u8; 47] {
    let mut c = [0u8; 47];
    if let Some(r) = out.triggers[1] {
        c[0] |= 0x04;
        c[10..21].copy_from_slice(&encode(r));
    }
    if let Some(l) = out.triggers[0] {
        c[0] |= 0x08;
        c[21..32].copy_from_slice(&encode(l));
    }
    if let Some([r, g, b]) = out.light_bar {
        c[1] |= 0x04;
        c[44] = r;
        c[45] = g;
        c[46] = b;
    }
    c
}

/// USB output report 0x02 (63 bytes).
pub fn usb_report(out: &Output) -> [u8; 63] {
    let mut r = [0u8; 63];
    r[0] = 0x02;
    r[1..48].copy_from_slice(&common(out));
    r
}

/// Bluetooth output report 0x31 (78 bytes) with sequence number `seq` (0-15).
pub fn bluetooth_report(out: &Output, seq: u8) -> [u8; 78] {
    let mut r = [0u8; 78];
    r[0] = 0x31;
    r[1] = (seq & 0x0f) << 4;
    r[2] = 0x10;
    r[3..50].copy_from_slice(&common(out));
    let crc = crc32(&[&[0xa2], &r[..74]]);
    r[74..].copy_from_slice(&crc.to_le_bytes());
    r
}

/// CRC-32 (IEEE, as zlib) over the concatenation of `parts`.
fn crc32(parts: &[&[u8]]) -> u32 {
    let mut crc = !0u32;
    for part in parts {
        for &b in *part {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
    }
    !crc
}

/// Sony's vendor id and the DualSense and DualSense Edge product ids.
pub const VENDOR_SONY: u16 = 0x054c;
pub const PRODUCT_DUALSENSE: u16 = 0x0ce6;
pub const PRODUCT_DUALSENSE_EDGE: u16 = 0x0df2;

/// How the controller is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Usb,
    Bluetooth,
}

/// Whether a HID device with these attributes is a DualSense.
pub fn is_dualsense_id(vendor: u16, product: u16) -> bool {
    vendor == VENDOR_SONY && matches!(product, PRODUCT_DUALSENSE | PRODUCT_DUALSENSE_EDGE)
}

/// The transport implied by the HID output report length (report id
/// included): 64 is USB, 78 or more is Bluetooth.
pub fn transport_from_output_len(len: u16) -> Option<Transport> {
    match len {
        64 => Some(Transport::Usb),
        78.. => Some(Transport::Bluetooth),
        _ => None,
    }
}

/// A HID device as enumerated: what the matching needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HidAttributes {
    pub vendor: u16,
    pub product: u16,
    pub output_len: u16,
}

/// The transport of a DualSense with these attributes, `None` for any other
/// device (or a DualSense whose output report length is unknown).
pub fn match_device(a: HidAttributes) -> Option<Transport> {
    if !is_dualsense_id(a.vendor, a.product) {
        return None;
    }
    transport_from_output_len(a.output_len)
}

/// `report` padded with zeros to the HID output report length `len`, as
/// `WriteFile` needs exactly that many bytes.
pub fn framed(report: &[u8], len: usize) -> Vec<u8> {
    let mut v = report.to_vec();
    if v.len() < len {
        v.resize(len, 0);
    }
    v
}

/// A DualSense found on the HID bus.
#[derive(Debug, Clone)]
pub struct Device {
    /// The device interface path.
    pub path: String,
    pub transport: Transport,
    /// The HID report length `WriteFile` must use.
    pub output_len: usize,
    /// The Windows container id of the physical device, when known (its audio
    /// endpoint shares it).
    pub container: Option<[u8; 16]>,
}

/// The latest output asked for, and whether it was written yet.
static WANTED: Mutex<(Output, bool)> = Mutex::new((
    Output {
        triggers: [None, None],
        light_bar: None,
    },
    true,
));
static CHANGED: Condvar = Condvar::new();

/// Asks for `out` to be shown; written by the output thread when it changed.
pub fn show(out: Output) {
    let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
    if wanted.0 != out {
        *wanted = (out, false);
        CHANGED.notify_one();
    }
}

#[cfg(windows)]
mod win {
    use super::{Device, HidAttributes, match_device};

    use windows::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, SP_DEVICE_INTERFACE_DATA,
        SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA, SetupDiDestroyDeviceInfoList,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        SetupDiGetDevicePropertyW,
    };
    use windows::Win32::Devices::HumanInterfaceDevice::{
        HIDD_ATTRIBUTES, HIDP_CAPS, HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid,
        HidD_GetPreparsedData, HidP_GetCaps, PHIDP_PREPARSED_DATA,
    };
    use windows::Win32::Devices::Properties::DEVPROPTYPE;
    use windows::Win32::Foundation::{
        CloseHandle, DEVPROPKEY, GENERIC_READ, GENERIC_WRITE, HANDLE,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        WriteFile,
    };
    use windows::core::{GUID, PCWSTR};

    /// `DEVPKEY_Device_ContainerId`.
    const CONTAINER_ID: DEVPROPKEY = DEVPROPKEY {
        fmtid: GUID::from_u128(0x8c7ed206_3f8a_4827_b3ab_ae9e1faefc6c),
        pid: 2,
    };

    /// An open controller (closed on drop).
    pub struct Open(pub HANDLE);

    impl Drop for Open {
        fn drop(&mut self) {
            // SAFETY: a handle this value opened.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    impl Open {
        pub fn write(&self, bytes: &[u8]) -> windows::core::Result<()> {
            let mut written = 0u32;
            // SAFETY: a valid handle and a buffer that outlives the call.
            unsafe { WriteFile(self.0, Some(bytes), Some(&mut written), None) }
        }
    }

    fn open_path(path: &[u16]) -> Option<HANDLE> {
        // SAFETY: `path` is NUL-terminated.
        unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .ok()
    }

    /// The attributes and output report length of the HID device on `handle`.
    fn attributes(handle: HANDLE) -> Option<HidAttributes> {
        // SAFETY: HID calls on a valid handle with out-parameters built here.
        unsafe {
            let mut a = HIDD_ATTRIBUTES {
                Size: size_of::<HIDD_ATTRIBUTES>() as u32,
                ..Default::default()
            };
            if !HidD_GetAttributes(handle, &mut a) {
                return None;
            }
            let mut prep = PHIDP_PREPARSED_DATA::default();
            if !HidD_GetPreparsedData(handle, &mut prep) {
                return None;
            }
            let mut caps = HIDP_CAPS::default();
            let status = HidP_GetCaps(prep, &mut caps);
            let _ = HidD_FreePreparsedData(prep);
            if status.0 < 0 {
                return None;
            }
            Some(HidAttributes {
                vendor: a.VendorID,
                product: a.ProductID,
                output_len: caps.OutputReportByteLength,
            })
        }
    }

    /// Every DualSense present, USB or Bluetooth.
    pub fn find_all() -> Vec<Device> {
        let mut found = Vec::new();
        // SAFETY: SetupAPI enumeration with buffers built here and freed below.
        unsafe {
            let guid = HidD_GetHidGuid();
            let Ok(set) = SetupDiGetClassDevsW(
                Some(&guid),
                PCWSTR::null(),
                None,
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            ) else {
                return found;
            };
            let mut index = 0;
            loop {
                let mut iface = SP_DEVICE_INTERFACE_DATA {
                    cbSize: size_of::<SP_DEVICE_INTERFACE_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiEnumDeviceInterfaces(set, None, &guid, index, &mut iface).is_err() {
                    break;
                }
                index += 1;
                let mut needed = 0u32;
                let _ =
                    SetupDiGetDeviceInterfaceDetailW(set, &iface, None, 0, Some(&mut needed), None);
                if (needed as usize) < size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() {
                    continue;
                }
                // 8-byte aligned storage for the variable-length detail.
                let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
                let detail = buf.as_mut_ptr().cast::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>();
                (*detail).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
                let mut info = SP_DEVINFO_DATA {
                    cbSize: size_of::<SP_DEVINFO_DATA>() as u32,
                    ..Default::default()
                };
                if SetupDiGetDeviceInterfaceDetailW(
                    set,
                    &iface,
                    Some(detail),
                    needed,
                    None,
                    Some(&mut info),
                )
                .is_err()
                {
                    continue;
                }
                let chars = (needed as usize - 4) / 2;
                let path_ptr = std::ptr::addr_of!((*detail).DevicePath).cast::<u16>();
                let units = std::slice::from_raw_parts(path_ptr, chars);
                let len = units.iter().position(|&c| c == 0).unwrap_or(units.len());
                let mut path: Vec<u16> = units[..len].to_vec();
                path.push(0);
                let Some(handle) = open_path(&path) else {
                    continue;
                };
                let open = Open(handle);
                let Some(attrs) = attributes(open.0) else {
                    continue;
                };
                let Some(transport) = match_device(attrs) else {
                    continue;
                };
                let mut container = [0u8; 16];
                let mut kind = DEVPROPTYPE(0);
                let have = SetupDiGetDevicePropertyW(
                    set,
                    &info,
                    &CONTAINER_ID,
                    &mut kind,
                    Some(&mut container),
                    None,
                    0,
                )
                .is_ok();
                found.push(Device {
                    path: String::from_utf16_lossy(&path[..path.len() - 1]),
                    transport,
                    output_len: usize::from(attrs.output_len),
                    container: have.then_some(container),
                });
            }
            let _ = SetupDiDestroyDeviceInfoList(set);
        }
        found
    }

    /// Opens `device` for writing.
    pub fn open(device: &Device) -> Option<Open> {
        let mut path: Vec<u16> = device.path.encode_utf16().collect();
        path.push(0);
        open_path(&path).map(Open)
    }
}

/// Container ids of the DualSenses present (their audio endpoint shares one).
#[cfg(windows)]
pub fn containers() -> Vec<[u8; 16]> {
    win::find_all()
        .into_iter()
        .filter_map(|d| d.container)
        .collect()
}

/// Starts the thread that writes the controller's output reports. It finds
/// the controller again when it is plugged in later or a write fails.
#[cfg(windows)]
pub fn start() {
    let spawned = std::thread::Builder::new().name("victory-dualsense".into()).spawn(|| {
        let mut device: Option<(Device, win::Open)> = None;
        let mut seq = 0u8;
        let mut announced = false;
        loop {
            let out = {
                let mut wanted = WANTED.lock().unwrap_or_else(|e| e.into_inner());
                while wanted.1 {
                    wanted = CHANGED.wait(wanted).unwrap_or_else(|e| e.into_inner());
                }
                wanted.1 = true;
                wanted.0
            };
            if device.is_none() {
                device = win::find_all().into_iter().find_map(|d| {
                    let file = win::open(&d)?;
                    tracing::info!(transport = ?d.transport, output_len = d.output_len, "DualSense: writing light bar and trigger effects to it");
                    Some((d, file))
                });
                if device.is_none() && !announced {
                    tracing::warn!("DualSense: none found on the HID bus; light bar and trigger effects are not shown");
                    announced = true;
                }
            }
            if let Some((d, file)) = device.as_ref() {
                let written = match d.transport {
                    Transport::Bluetooth => {
                        seq = (seq + 1) & 0x0f;
                        file.write(&framed(&bluetooth_report(&out, seq), d.output_len))
                    }
                    Transport::Usb => file.write(&framed(&usb_report(&out), d.output_len)),
                };
                if let Err(e) = written {
                    tracing::warn!(error = %e, "DualSense: write failed; looking for it again");
                    device = None;
                    // Retry with this output once it is found again.
                    WANTED.lock().unwrap_or_else(|e| e.into_inner()).1 = false;
                    std::thread::sleep(std::time::Duration::from_secs(2));
                }
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "DualSense: the output thread did not start");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigger_encodings() {
        assert_eq!(encode(Trigger::Off), [5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        // Weapon from 2 to 6 at full strength: the bytes tested on a pad.
        assert_eq!(
            encode(Trigger::Weapon {
                start: 2,
                end: 6,
                strength: 8
            }),
            [0x25, 0x44, 0x00, 0x07, 0, 0, 0, 0, 0, 0, 0]
        );
        // Vibration from zone 4, amplitude 8, 30 Hz: zones 4-9, 7 in each.
        let v = encode(Trigger::Vibration {
            position: 4,
            amplitude: 8,
            frequency: 30,
        });
        let force: u32 = (4..10).map(|z| 7u32 << (3 * z)).sum();
        assert_eq!(v[..3], [0x26, 0xf0, 0x03]);
        assert_eq!(u32::from_le_bytes(v[3..7].try_into().unwrap()), force);
        assert_eq!(v[9], 30);
        // Feedback from zone 5 at strength 3.
        let f = encode(Trigger::Feedback {
            position: 5,
            strength: 3,
        });
        assert_eq!(f[0], 0x21);
        assert_eq!(u16::from_le_bytes([f[1], f[2]]), 0b11_1110_0000);
        assert_eq!(
            u32::from_le_bytes(f[3..7].try_into().unwrap()),
            (5..10).map(|z| 2u32 << (3 * z)).sum()
        );
        // Per zone, as the title's multi-position effects send it.
        let m = encode(Trigger::MultiFeedback([0, 0, 0, 0, 0, 0, 2, 3, 2, 2]));
        assert_eq!(u16::from_le_bytes([m[1], m[2]]), 0b11_1100_0000);
        assert_eq!(encode(Trigger::MultiFeedback([0; 10]))[0], 0x05);
        // A slope from 1 to 8 over zones 0-7.
        let s = encode(Trigger::Slope {
            start: 0,
            end: 7,
            start_strength: 1,
            end_strength: 8,
        });
        assert_eq!(u16::from_le_bytes([s[1], s[2]]), 0x3ff);
        assert_eq!(s[3] & 7, 0);
    }

    #[test]
    fn reports() {
        let out = Output {
            triggers: [
                None,
                Some(Trigger::Weapon {
                    start: 2,
                    end: 6,
                    strength: 8,
                }),
            ],
            light_bar: Some([255, 0, 255]),
        };
        let usb = usb_report(&out);
        assert_eq!((usb[0], usb[1], usb[2]), (0x02, 0x04, 0x04));
        assert_eq!(usb[11..15], [0x25, 0x44, 0x00, 0x07]);
        assert_eq!(usb[45..48], [255, 0, 255]);
        let bt = bluetooth_report(&out, 3);
        assert_eq!(bt[..5], [0x31, 0x30, 0x10, 0x04, 0x04]);
        assert_eq!(bt[3..50], usb[1..48]);
        assert_eq!(crc32(&[b"123456789"]), 0xcbf4_3926);
        let crc = u32::from_le_bytes(bt[74..].try_into().unwrap());
        assert_eq!(crc, crc32(&[&[0xa2], &bt[..74]]));
    }

    #[test]
    fn devices() {
        let attrs = |vendor, product, output_len| HidAttributes {
            vendor,
            product,
            output_len,
        };
        assert_eq!(
            match_device(attrs(0x054c, 0x0ce6, 64)),
            Some(Transport::Usb)
        );
        assert_eq!(
            match_device(attrs(0x054c, 0x0df2, 64)),
            Some(Transport::Usb)
        );
        assert_eq!(
            match_device(attrs(0x054c, 0x0ce6, 78)),
            Some(Transport::Bluetooth)
        );
        assert_eq!(
            match_device(attrs(0x054c, 0x0ce6, 547)),
            Some(Transport::Bluetooth)
        );
        // Unknown report length, other product, other vendor.
        assert_eq!(match_device(attrs(0x054c, 0x0ce6, 0)), None);
        assert_eq!(match_device(attrs(0x054c, 0x09cc, 64)), None);
        assert_eq!(match_device(attrs(0x046d, 0x0ce6, 64)), None);
    }

    #[test]
    fn framing() {
        let usb = usb_report(&Output::default());
        let f = framed(&usb, 64);
        assert_eq!(f.len(), 64);
        assert_eq!(f[..63], usb);
        assert_eq!(f[63], 0);
        let bt = bluetooth_report(&Output::default(), 0);
        assert_eq!(framed(&bt, 78), bt);
        assert_eq!(framed(&bt, 70).len(), 78);
    }

    #[test]
    fn known_report_bytes() {
        // Light bar only, USB: id, valid flag 1 bit 2, colour at the end.
        let out = Output {
            triggers: [None, None],
            light_bar: Some([1, 2, 3]),
        };
        let usb = usb_report(&out);
        assert_eq!(usb[..3], [0x02, 0x00, 0x04]);
        assert_eq!(usb[45..48], [1, 2, 3]);
        assert!(usb[3..45].iter().all(|&b| b == 0));
        // Both triggers, left Off: flags 0x0c, each effect in its slot.
        let out = Output {
            triggers: [Some(Trigger::Off), Some(Trigger::Off)],
            light_bar: None,
        };
        let usb = usb_report(&out);
        assert_eq!(usb[1], 0x0c);
        assert_eq!(usb[11], 0x05);
        assert_eq!(usb[22], 0x05);
    }

    #[test]
    fn bluetooth_crc_matches_independent_computation() {
        let bt = bluetooth_report(&Output::default(), 15);
        assert_eq!(bt[1], 0xf0);
        assert_eq!(bt[2], 0x10);
        // Bitwise reference over the 0xa2 seed byte and the first 74 bytes.
        let mut crc = 0xffff_ffffu32;
        for &b in std::iter::once(&0xa2u8).chain(bt[..74].iter()) {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        assert_eq!(u32::from_le_bytes(bt[74..].try_into().unwrap()), !crc);
        // zlib check values.
        assert_eq!(crc32(&[b""]), 0);
        assert_eq!(crc32(&[b"a"]), 0xe8b7_be43);
        assert_eq!(crc32(&[b"1234", b"56789"]), 0xcbf4_3926);
    }
}
