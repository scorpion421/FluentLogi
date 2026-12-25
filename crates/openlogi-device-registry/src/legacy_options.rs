//! Curated hardware identity catalog for legacy `Logitech Options` (`10.26.14`),
//! `HID++ 1.0` Unifying peripherals, and `UsbHidOnly` (`RomMice`) wired classics.
//!
//! Covers devices from `Logitech Options 10.26.14`, `options_devices.json`,
//! `guru_devices.json`, and `swcrosslink.xml`, bridging legacy wireless/USB/BT
//! product IDs and XML model IDs to curated asset depot `modelId`s and
//! per-model `HID++ 1.0` register capability profiles.

use crate::LOGITECH_VENDOR_ID;

/// Peripheral category for a legacy `Logitech Options` device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LegacyDeviceKind {
    /// Standard or ergonomic mouse.
    Mouse,
    /// Full-size, compact, split, solar, or living-room keyboard.
    Keyboard,
    /// Thumb-operated or finger-operated trackball.
    Trackball,
    /// Standalone wireless multi-touch touchpad.
    Touchpad,
    /// Presentation clicker / spotlight remote.
    Presenter,
}

/// Wire protocol family spoken by a legacy `Logitech Options` device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LegacyProtocolFamily {
    /// Feature-indexed `HID++ 2.0` (`>= 2.0`, including `4.x`).
    Hidpp20,
    /// Register-based `HID++ 1.0` (`0x00`/`0x01`, `0x07`/`0x0d`, `0x09`, `0x17`, `0x63`).
    Hidpp10,
    /// Pure USB HID device with no `HID++` vendor collection (`RomMice` / wired classics).
    UsbHidOnly,
}

/// Hardware DPI register (`0x63`) lookup table for a `HID++ 1.0` mouse or trackball.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hidpp10DpiTable {
    /// Static `(raw_register_0x63_byte, dpi)` pairs supported by the sensor.
    pub entries: &'static [(u8, u16)],
    /// Out-of-the-box sensor resolution in DPI.
    pub default_dpi: u16,
}

impl Hidpp10DpiTable {
    /// Resolve a raw `HID++ 1.0` register `0x63` byte into its sensor DPI value.
    #[must_use]
    pub const fn dpi_for_raw(&self, raw: u8) -> Option<u16> {
        let mut idx = 0;
        while idx < self.entries.len() {
            let (entry_raw, entry_dpi) = self.entries[idx];
            if entry_raw == raw {
                return Some(entry_dpi);
            }
            idx += 1;
        }
        None
    }

    /// Resolve an exact sensor DPI value into its `HID++ 1.0` register `0x63` byte.
    #[must_use]
    pub const fn raw_for_dpi(&self, dpi: u16) -> Option<u8> {
        let mut idx = 0;
        while idx < self.entries.len() {
            let (entry_raw, entry_dpi) = self.entries[idx];
            if entry_dpi == dpi {
                return Some(entry_raw);
            }
            idx += 1;
        }
        None
    }
}

/// Supported `HID++ 1.0` register capabilities for a pre-2.0 Unifying/Nano device.
#[expect(
    clippy::struct_excessive_bools,
    reason = "HID++ 1.0 register capability profile carries independent hardware feature flags"
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hidpp10Profile {
    /// Supports extra button / F-key notification diversion via registers `0x00`/`0x01`.
    pub supports_extra_buttons: bool,
    /// Supports high-resolution vertical wheel reporting via register `0x01`.
    pub supports_hires_wheel: bool,
    /// Supports hardware left/right primary button swap via register `0x01`.
    pub supports_button_swap: bool,
    /// Supports hardware `Fn` key inversion via register `0x09`.
    pub supports_fn_swap: bool,
    /// Supports keyboard illumination control via register `0x17` (`K800 0x2010`).
    pub supports_illumination: bool,
    /// Optional sensor DPI table driven through register `0x63`.
    pub dpi_table: Option<Hidpp10DpiTable>,
}

/// Complete identity, protocol, and asset-bridge record for a legacy `Logitech Options` device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyOptionsDescriptor {
    /// Stable ASCII slug identifying this model family in diagnostics and logs.
    pub id: &'static str,
    /// Canonical marketed product name.
    pub canonical_name: &'static str,
    /// Peripheral category (`Mouse`, `Keyboard`, `Trackball`, `Touchpad`, `Presenter`).
    pub kind: LegacyDeviceKind,
    /// Primary protocol family (`Hidpp20`, `Hidpp10`, `UsbHidOnly`).
    pub protocol: LegacyProtocolFamily,
    /// Unifying, Nano, or Lightspeed wireless product IDs (`WPID`s).
    pub wpids: &'static [u16],
    /// Direct Bluetooth / BTLE product IDs under [`LOGITECH_VENDOR_ID`].
    pub bluetooth_pids: &'static [u16],
    /// Direct wired USB product IDs under [`LOGITECH_VENDOR_ID`].
    pub usb_pids: &'static [u16],
    /// Lowercase hexadecimal model IDs (without `"0x"` or leading zeros) used in
    /// `Logitech Options` XML profiles, `controlids.xml`, and migration tables.
    pub options_model_ids: &'static [&'static str],
    /// Optional bridge to an existing or sibling depot `modelId` in `data/assets/index.json`.
    pub asset_model_id_hint: Option<&'static str>,
    /// Register capability profile when [`Self::protocol`] is [`LegacyProtocolFamily::Hidpp10`].
    pub hidpp10_profile: Option<Hidpp10Profile>,
}

/// `Performance Mouse MX` (`0x101a`): `0x81..=0x8f` (`100..=1500` DPI, step `100`, default `1000`).
pub const PERFORMANCE_MX_DPI_TABLE: Hidpp10DpiTable = Hidpp10DpiTable {
    entries: &[
        (0x81, 100),
        (0x82, 200),
        (0x83, 300),
        (0x84, 400),
        (0x85, 500),
        (0x86, 600),
        (0x87, 700),
        (0x88, 800),
        (0x89, 900),
        (0x8a, 1000),
        (0x8b, 1100),
        (0x8c, 1200),
        (0x8d, 1300),
        (0x8e, 1400),
        (0x8f, 1500),
    ],
    default_dpi: 1000,
};

/// `Anywhere Mouse MX` (`0x1017`): `400`, `800`, `1200`, `1600` DPI (default `800`).
pub const ANYWHERE_MX_DPI_TABLE: Hidpp10DpiTable = Hidpp10DpiTable {
    entries: &[(0x84, 400), (0x88, 800), (0x8c, 1200), (0x90, 1600)],
    default_dpi: 800,
};

/// `Marathon Mouse M705` (`0x101b`): `400`, `800`, `1000`, `1200`, `1600` DPI (default `1000`).
pub const M705_DPI_TABLE: Hidpp10DpiTable = Hidpp10DpiTable {
    entries: &[
        (0x84, 400),
        (0x88, 800),
        (0x8a, 1000),
        (0x8c, 1200),
        (0x90, 1600),
    ],
    default_dpi: 1000,
};

/// `Wireless Trackball M570` (`0x1028`): `300`, `400`, `540`, `800` DPI (default `540`).
pub const M570_DPI_TABLE: Hidpp10DpiTable = Hidpp10DpiTable {
    entries: &[(0x83, 300), (0x84, 400), (0x85, 540), (0x88, 800)],
    default_dpi: 540,
};

const HIDPP10_BASIC_MOUSE: Hidpp10Profile = Hidpp10Profile {
    supports_extra_buttons: true,
    supports_hires_wheel: false,
    supports_button_swap: true,
    supports_fn_swap: false,
    supports_illumination: false,
    dpi_table: None,
};

const HIDPP10_FN_KEYBOARD: Hidpp10Profile = Hidpp10Profile {
    supports_extra_buttons: true,
    supports_hires_wheel: false,
    supports_button_swap: false,
    supports_fn_swap: true,
    supports_illumination: false,
    dpi_table: None,
};

/// Curated catalog of devices supported by legacy `Logitech Options 10.26.14`,
/// `options_devices.json`, `guru_devices.json`, and `swcrosslink.xml`.
pub const LEGACY_OPTIONS_DEVICES: &[LegacyOptionsDescriptor] = &[
    // -- HID++ 1.0 Unifying / Nano Mice, Trackballs & Keyboards --
    LegacyOptionsDescriptor {
        id: "performance_mx",
        canonical_name: "Performance Mouse MX",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x101a],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["101a", "4101a"],
        asset_model_id_hint: Some("4101a"),
        hidpp10_profile: Some(Hidpp10Profile {
            supports_extra_buttons: true,
            supports_hires_wheel: true,
            supports_button_swap: true,
            supports_fn_swap: false,
            supports_illumination: false,
            dpi_table: Some(PERFORMANCE_MX_DPI_TABLE),
        }),
    },
    LegacyOptionsDescriptor {
        id: "anywhere_mx",
        canonical_name: "Anywhere Mouse MX",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x1017],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["1017", "41017"],
        asset_model_id_hint: Some("41017"),
        hidpp10_profile: Some(Hidpp10Profile {
            supports_extra_buttons: true,
            supports_hires_wheel: true,
            supports_button_swap: true,
            supports_fn_swap: false,
            supports_illumination: false,
            dpi_table: Some(ANYWHERE_MX_DPI_TABLE),
        }),
    },
    LegacyOptionsDescriptor {
        id: "m705_hidpp10",
        canonical_name: "Marathon Mouse M705",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x101b],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["101b", "4101b"],
        asset_model_id_hint: Some("4101b"),
        hidpp10_profile: Some(Hidpp10Profile {
            supports_extra_buttons: true,
            supports_hires_wheel: true,
            supports_button_swap: true,
            supports_fn_swap: false,
            supports_illumination: false,
            dpi_table: Some(M705_DPI_TABLE),
        }),
    },
    LegacyOptionsDescriptor {
        id: "m570_hidpp10",
        canonical_name: "Wireless Trackball M570",
        kind: LegacyDeviceKind::Trackball,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x1028],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["1028", "41028"],
        asset_model_id_hint: Some("41028"),
        hidpp10_profile: Some(Hidpp10Profile {
            supports_extra_buttons: true,
            supports_hires_wheel: false,
            supports_button_swap: true,
            supports_fn_swap: false,
            supports_illumination: false,
            dpi_table: Some(M570_DPI_TABLE),
        }),
    },
    LegacyOptionsDescriptor {
        id: "m510_hidpp10",
        canonical_name: "Wireless Mouse M510",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x1025],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["1025", "41025"],
        asset_model_id_hint: Some("44051"),
        hidpp10_profile: Some(HIDPP10_BASIC_MOUSE),
    },
    LegacyOptionsDescriptor {
        id: "m505",
        canonical_name: "Wireless Mouse M505",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x101d],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["101d", "4101d"],
        asset_model_id_hint: None,
        hidpp10_profile: Some(HIDPP10_BASIC_MOUSE),
    },
    LegacyOptionsDescriptor {
        id: "m310_hidpp10",
        canonical_name: "Wireless Mouse M310",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x1024],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["1024", "41024"],
        asset_model_id_hint: Some("44055"),
        hidpp10_profile: Some(Hidpp10Profile {
            supports_extra_buttons: false,
            supports_hires_wheel: false,
            supports_button_swap: true,
            supports_fn_swap: false,
            supports_illumination: false,
            dpi_table: None,
        }),
    },
    LegacyOptionsDescriptor {
        id: "k800_hidpp10",
        canonical_name: "Wireless Illuminated Keyboard K800",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x2010],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["2010", "42010"],
        asset_model_id_hint: Some("4406e"),
        hidpp10_profile: Some(Hidpp10Profile {
            supports_extra_buttons: true,
            supports_hires_wheel: false,
            supports_button_swap: false,
            supports_fn_swap: true,
            supports_illumination: true,
            dpi_table: None,
        }),
    },
    LegacyOptionsDescriptor {
        id: "k350_wave",
        canonical_name: "Wireless Keyboard K350",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x200a],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["200a", "4200a"],
        asset_model_id_hint: None,
        hidpp10_profile: Some(HIDPP10_FN_KEYBOARD),
    },
    LegacyOptionsDescriptor {
        id: "k520",
        canonical_name: "Wireless Keyboard K520",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x2011],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["2011", "42011"],
        asset_model_id_hint: None,
        hidpp10_profile: Some(HIDPP10_FN_KEYBOARD),
    },
    LegacyOptionsDescriptor {
        id: "mk710",
        canonical_name: "Wireless Desktop Keyboard MK700 / MK710",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp10,
        wpids: &[0x2008],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["2008", "42008"],
        asset_model_id_hint: None,
        hidpp10_profile: Some(HIDPP10_FN_KEYBOARD),
    },
    // -- Pure USB HID Classics (`RomMice` & Wired Keyboards) --
    LegacyOptionsDescriptor {
        id: "m500_usb",
        canonical_name: "Corded Mouse M500",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::UsbHidOnly,
        wpids: &[],
        bluetooth_pids: &[],
        usb_pids: &[0xc069],
        options_model_ids: &["c069", "8c069"],
        asset_model_id_hint: Some("8c093"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "trackman_marble",
        canonical_name: "TrackMan Marble",
        kind: LegacyDeviceKind::Trackball,
        protocol: LegacyProtocolFamily::UsbHidOnly,
        wpids: &[],
        bluetooth_pids: &[],
        usb_pids: &[0xc408],
        options_model_ids: &["c408", "8c408"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "ls1_laser_mouse",
        canonical_name: "USB Laser Mouse LS1",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::UsbHidOnly,
        wpids: &[],
        bluetooth_pids: &[],
        usb_pids: &[0xc062],
        options_model_ids: &["c062", "8c062"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k740_illuminated",
        canonical_name: "Illuminated Keyboard K740",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::UsbHidOnly,
        wpids: &[],
        bluetooth_pids: &[],
        usb_pids: &[0xc318],
        options_model_ids: &["c318", "8c318"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    // -- HID++ 2.0 Mice & Trackballs --
    LegacyOptionsDescriptor {
        id: "mx_master",
        canonical_name: "MX Master",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4041, 0x4060, 0x4071],
        bluetooth_pids: &[0xb012, 0xb017, 0xb01e],
        usb_pids: &[],
        options_model_ids: &[
            "4041", "4060", "4071", "b012", "b017", "b01e", "6b012", "6b017", "6b01e",
        ],
        asset_model_id_hint: Some("6b012"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_anywhere_2",
        canonical_name: "MX Anywhere 2",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x404a],
        bluetooth_pids: &[0xb013],
        usb_pids: &[],
        options_model_ids: &["404a", "b013", "6b013"],
        asset_model_id_hint: Some("6b013"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_anywhere_2_restage",
        canonical_name: "MX Anywhere 2",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x405a],
        bluetooth_pids: &[0xb018],
        usb_pids: &[],
        options_model_ids: &["405a", "b018", "6b018", "6b018_3", "6bbbb"],
        asset_model_id_hint: Some("6b018"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_master_2s",
        canonical_name: "MX Master 2S",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4069],
        bluetooth_pids: &[0xb019],
        usb_pids: &[],
        options_model_ids: &["4069", "b019", "6b019"],
        asset_model_id_hint: Some("6b019"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_anywhere_2s",
        canonical_name: "MX Anywhere 2S",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x406a],
        bluetooth_pids: &[0xb01a],
        usb_pids: &[],
        options_model_ids: &["406a", "b01a", "6b01a"],
        asset_model_id_hint: Some("6b01a"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_master_3",
        canonical_name: "MX Master 3",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4082],
        bluetooth_pids: &[0xb023, 0xb028],
        usb_pids: &[],
        options_model_ids: &["4082", "b023", "6b023", "b028", "2b028"],
        asset_model_id_hint: Some("6b023"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_anywhere_3",
        canonical_name: "MX Anywhere 3",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4090],
        bluetooth_pids: &[0xb025, 0xb02d],
        usb_pids: &[],
        options_model_ids: &["4090", "b025", "6b025", "b02d", "2b02d"],
        asset_model_id_hint: Some("6b025"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_vertical",
        canonical_name: "MX Vertical",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x407b],
        bluetooth_pids: &[0xb020],
        usb_pids: &[0xc08a],
        options_model_ids: &["407b", "b020", "c08a", "eb020"],
        asset_model_id_hint: Some("eb020"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_ergo",
        canonical_name: "MX Ergo",
        kind: LegacyDeviceKind::Trackball,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x406f],
        bluetooth_pids: &[0xb01d],
        usb_pids: &[],
        options_model_ids: &["406f", "b01d", "6b01d"],
        asset_model_id_hint: Some("6b01d"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "ergo_m575",
        canonical_name: "ERGO M575",
        kind: LegacyDeviceKind::Trackball,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4096],
        bluetooth_pids: &[0xb027],
        usb_pids: &[],
        options_model_ids: &["4096", "b027", "6b027"],
        asset_model_id_hint: Some("6b027"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m720_triathlon",
        canonical_name: "M720 Triathlon",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x405e],
        bluetooth_pids: &[0xb015],
        usb_pids: &[],
        options_model_ids: &["405e", "b015", "6b015"],
        asset_model_id_hint: Some("6b015"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m585_m590",
        canonical_name: "M585 / M590 Multi-Device",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x406b],
        bluetooth_pids: &[0xb01b],
        usb_pids: &[],
        options_model_ids: &["406b", "b01b", "6b01b"],
        asset_model_id_hint: Some("6b01b"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m535_m337",
        canonical_name: "Bluetooth Mouse M336 / M337 / M535",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb014, 0xb016],
        usb_pids: &[],
        options_model_ids: &["b014", "1b014", "b016", "1b016"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m350_pebble",
        canonical_name: "Pebble M350",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4080],
        bluetooth_pids: &[0xb021],
        usb_pids: &[],
        options_model_ids: &["4080", "b021", "6b021"],
        asset_model_id_hint: Some("6b021"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "pop_mouse",
        canonical_name: "POP Mouse",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb030],
        usb_pids: &[],
        options_model_ids: &["b030", "2b030"],
        asset_model_id_hint: Some("2b030"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m500s_corded",
        canonical_name: "Corded Mouse M500s",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[],
        usb_pids: &[0xc093],
        options_model_ids: &["c093", "8c093"],
        asset_model_id_hint: Some("8c093"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m325",
        canonical_name: "Wireless Mouse M325",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x400a],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["400a", "4400a", "44094"],
        asset_model_id_hint: Some("44094"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m185_m225",
        canonical_name: "Wireless Mouse M185 / M225",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4008],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4008", "44008"],
        asset_model_id_hint: Some("4091"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "rom_wireless_mouse",
        canonical_name: "Wireless Mouse",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4054],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4054", "44054"],
        asset_model_id_hint: Some("4054"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m310_hidpp20",
        canonical_name: "Wireless Mouse M310",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4055],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4055", "44055"],
        asset_model_id_hint: Some("44055"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m187",
        canonical_name: "Wireless Mini Mouse M187",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4019],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4019", "44019"],
        asset_model_id_hint: Some("4054"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m235_m315",
        canonical_name: "Wireless Mouse M235 / M315",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4009],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4009", "44009"],
        asset_model_id_hint: Some("44055"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m280_m320_m330",
        canonical_name: "Wireless Mouse M275 / M280 / M320 / M330",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4028, 0x4040, 0x4057, 0x4058],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4028", "4040", "4057", "4058", "44057", "44058"],
        asset_model_id_hint: Some("44057"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m510_hidpp20",
        canonical_name: "Wireless Mouse M510",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4051],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4051", "44051"],
        asset_model_id_hint: Some("44051"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m525",
        canonical_name: "Wireless Mouse M525",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4013],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4013", "44013"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m560",
        canonical_name: "Wireless Mouse M560",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x402d],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["402d", "4402d"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m545_m546",
        canonical_name: "Wireless Mouse M545 / M546",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4029],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4029", "44029"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "m705_hidpp20",
        canonical_name: "Marathon Mouse M705",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x406d],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["406d", "4406d"],
        asset_model_id_hint: Some("4101b"),
        hidpp10_profile: None,
    },
    // -- HID++ 2.0 Touchpads & Touch Mice --
    LegacyOptionsDescriptor {
        id: "t650_touchpad",
        canonical_name: "Rechargeable Touchpad T650",
        kind: LegacyDeviceKind::Touchpad,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4101],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4101", "44101"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "t620_touch_mouse",
        canonical_name: "Touch Mouse T620",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4027],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4027", "44027"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "t630_touch_mouse",
        canonical_name: "Ultrathin Touch Mouse T630 / T631",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb00c, 0xb00d],
        usb_pids: &[],
        options_model_ids: &["b00c", "1b00c", "b00d", "1b00d"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "t400_zone_touch",
        canonical_name: "Zone Touch Mouse T400",
        kind: LegacyDeviceKind::Mouse,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4026],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4026", "44026"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    // -- HID++ 2.0 Keyboards --
    LegacyOptionsDescriptor {
        id: "k750_solar",
        canonical_name: "Wireless Solar Keyboard K750",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4002, 0x400f],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4002", "44002", "400f", "4400f"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k800_hidpp20",
        canonical_name: "Wireless Illuminated Keyboard K800",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x406e],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["406e", "4406e"],
        asset_model_id_hint: Some("4406e"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k830_living_room",
        canonical_name: "Illuminated Living-Room Keyboard K830",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4032, 0x404c],
        bluetooth_pids: &[0xb335],
        usb_pids: &[],
        options_model_ids: &["4032", "44032", "404c", "4404c", "b335", "6b335"],
        asset_model_id_hint: Some("6b335"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k540e",
        canonical_name: "Wireless Keyboard K540e",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4077, 0x4076],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4077", "44077", "4076", "44076"],
        asset_model_id_hint: Some("4076"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k850_multi_device",
        canonical_name: "K850 Performance Wireless Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4062],
        bluetooth_pids: &[0xb34d],
        usb_pids: &[0xc080],
        options_model_ids: &["c080", "8c080", "4062", "b34d", "6b34d"],
        asset_model_id_hint: Some("6b34d"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k780_multi_device",
        canonical_name: "K780 Multi-Device Wireless Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x405b],
        bluetooth_pids: &[0xb33b],
        usb_pids: &[],
        options_model_ids: &["405b", "b33b", "6b33b"],
        asset_model_id_hint: Some("6b33b"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k375s_multi_device",
        canonical_name: "K375s Multi-Device Wireless Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4061],
        bluetooth_pids: &[0xb34c],
        usb_pids: &[],
        options_model_ids: &["4061", "b34c", "6b34c"],
        asset_model_id_hint: Some("6b34c"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k380_multi_device",
        canonical_name: "K380 Multi-Device Bluetooth Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb342, 0xb362],
        usb_pids: &[],
        options_model_ids: &["b342", "1b342", "b362", "1b362"],
        asset_model_id_hint: Some("1b342"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k400_plus",
        canonical_name: "Wireless Touch Keyboard K400 / K400r / K400 Plus",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x400e, 0x4024, 0x404b, 0x404d],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &[
            "400e", "4400e", "4024", "44024", "404b", "4404b", "404d", "4404d",
        ],
        asset_model_id_hint: Some("4404d"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "craft",
        canonical_name: "Craft Advanced Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4066],
        bluetooth_pids: &[0xb350],
        usb_pids: &[],
        options_model_ids: &["4066", "b350", "6b350"],
        asset_model_id_hint: Some("6b350"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "ergo_k860",
        canonical_name: "ERGO K860 Split Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4088],
        bluetooth_pids: &[0xb359],
        usb_pids: &[],
        options_model_ids: &["4088", "b359", "6b359"],
        asset_model_id_hint: Some("6b359"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_keys",
        canonical_name: "MX Keys Wireless Keyboard",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x408a, 0x4092],
        bluetooth_pids: &[0xb35b, 0xb361],
        usb_pids: &[],
        options_model_ids: &["408a", "b35b", "6b35b", "4092", "b361", "6b361"],
        asset_model_id_hint: Some("6b35b"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "mx_keys_mini",
        canonical_name: "MX Keys Mini",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb363, 0xb369],
        usb_pids: &[],
        options_model_ids: &["b363", "2b363", "b369", "2b369"],
        asset_model_id_hint: Some("2b363"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "pop_keys",
        canonical_name: "POP Keys",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb365],
        usb_pids: &[],
        options_model_ids: &["b365", "2b365"],
        asset_model_id_hint: Some("2b365"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k360",
        canonical_name: "Wireless Keyboard K360",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4004],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4004", "44004"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k270",
        canonical_name: "Wireless Keyboard K270",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4003],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4003", "44003"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k330",
        canonical_name: "Wireless Keyboard K330",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x4016],
        bluetooth_pids: &[],
        usb_pids: &[],
        options_model_ids: &["4016", "44016"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "k480_multi_device",
        canonical_name: "Bluetooth Multi-Device Keyboard K480",
        kind: LegacyDeviceKind::Keyboard,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[],
        bluetooth_pids: &[0xb330, 0xb33d],
        usb_pids: &[],
        options_model_ids: &["b330", "1b330", "b33d", "1b33d"],
        asset_model_id_hint: None,
        hidpp10_profile: None,
    },
    // -- HID++ 2.0 Presentation Remotes (`guru_devices.json`) --
    LegacyOptionsDescriptor {
        id: "spotlight_presenter",
        canonical_name: "Spotlight Presentation Remote",
        kind: LegacyDeviceKind::Presenter,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x405c],
        bluetooth_pids: &[0xb503],
        usb_pids: &[],
        options_model_ids: &["405c", "b503", "6b503"],
        asset_model_id_hint: Some("6b503"),
        hidpp10_profile: None,
    },
    LegacyOptionsDescriptor {
        id: "r500_presenter",
        canonical_name: "R500 Laser Presentation Remote",
        kind: LegacyDeviceKind::Presenter,
        protocol: LegacyProtocolFamily::Hidpp20,
        wpids: &[0x407a],
        bluetooth_pids: &[0xb505],
        usb_pids: &[],
        options_model_ids: &["407a", "b505", "6b505"],
        asset_model_id_hint: Some("6b505"),
        hidpp10_profile: None,
    },
];

/// Look up a legacy `Logitech Options` descriptor by Unifying/Nano/Lightspeed `WPID`.
#[must_use]
pub fn find_by_wpid(wpid: u16) -> Option<&'static LegacyOptionsDescriptor> {
    LEGACY_OPTIONS_DEVICES
        .iter()
        .find(|device| device.wpids.contains(&wpid))
}

/// Look up a legacy `Logitech Options` descriptor by direct USB vendor and product ID.
#[must_use]
pub fn find_by_usb_pid(vendor_id: u16, product_id: u16) -> Option<&'static LegacyOptionsDescriptor> {
    if vendor_id != LOGITECH_VENDOR_ID {
        return None;
    }
    LEGACY_OPTIONS_DEVICES
        .iter()
        .find(|device| device.usb_pids.contains(&product_id))
}

/// Look up a legacy `Logitech Options` descriptor by direct Bluetooth vendor and product ID.
#[must_use]
pub fn find_by_bluetooth_pid(
    vendor_id: u16,
    product_id: u16,
) -> Option<&'static LegacyOptionsDescriptor> {
    if vendor_id != LOGITECH_VENDOR_ID {
        return None;
    }
    LEGACY_OPTIONS_DEVICES
        .iter()
        .find(|device| device.bluetooth_pids.contains(&product_id))
}

/// Look up a pure USB HID device (`RomMice` / wired classic with no `HID++` interface)
/// by USB vendor and product ID.
#[must_use]
pub fn find_usb_hid_only(
    vendor_id: u16,
    product_id: u16,
) -> Option<&'static LegacyOptionsDescriptor> {
    find_by_usb_pid(vendor_id, product_id)
        .filter(|device| device.protocol == LegacyProtocolFamily::UsbHidOnly)
}

/// Look up a legacy `Logitech Options` descriptor by its XML/DLL hexadecimal model ID.
///
/// Matching is ASCII case-insensitive and strips surrounding whitespace, an
/// optional `"0x"` / `"0X"` prefix, and leading zeros. Derivative suffixes such
/// as `"_ext1"` or `"_3"` fall back to the base model ID when no exact derivative
/// entry matches.
#[must_use]
pub fn find_by_options_model_id(model_id: &str) -> Option<&'static LegacyOptionsDescriptor> {
    let normalized = normalize_hex_model_token(model_id);
    if normalized.is_empty() {
        return None;
    }
    if let Some(exact) = LEGACY_OPTIONS_DEVICES.iter().find(|device| {
        device
            .options_model_ids
            .iter()
            .any(|candidate| candidate.eq_ignore_ascii_case(normalized))
    }) {
        return Some(exact);
    }
    if let Some((base, _)) = normalized.split_once('_') {
        let base_norm = normalize_hex_model_token(base);
        if !base_norm.is_empty() {
            return LEGACY_OPTIONS_DEVICES.iter().find(|device| {
                device
                    .options_model_ids
                    .iter()
                    .any(|candidate| candidate.eq_ignore_ascii_case(base_norm))
            });
        }
    }
    None
}

fn normalize_hex_model_token(raw: &str) -> &str {
    let trimmed = raw.trim_matches(|ch: char| ch.is_ascii_whitespace());
    let without_prefix = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    if without_prefix.is_empty() {
        return "";
    }
    let stripped = without_prefix.trim_start_matches('0');
    if stripped.is_empty() { "0" } else { stripped }
}

#[cfg(test)]
mod tests {
    use super::{
        ANYWHERE_MX_DPI_TABLE, LEGACY_OPTIONS_DEVICES, LegacyDeviceKind, LegacyProtocolFamily,
        M570_DPI_TABLE, M705_DPI_TABLE, PERFORMANCE_MX_DPI_TABLE, find_by_bluetooth_pid,
        find_by_options_model_id, find_by_usb_pid, find_by_wpid, find_usb_hid_only,
    };
    use crate::LOGITECH_VENDOR_ID;

    #[test]
    fn ids_wpids_usb_pids_bluetooth_pids_and_model_ids_have_zero_duplicates() {
        for (idx, device) in LEGACY_OPTIONS_DEVICES.iter().enumerate() {
            assert!(!device.id.is_empty(), "empty descriptor id at {idx}");
            assert!(
                !device.canonical_name.is_empty(),
                "empty canonical_name on {}",
                device.id
            );
            assert_eq!(
                device.protocol == LegacyProtocolFamily::Hidpp10,
                device.hidpp10_profile.is_some(),
                "hidpp10_profile presence must match protocol on {}",
                device.id
            );

            for earlier in &LEGACY_OPTIONS_DEVICES[..idx] {
                assert_ne!(
                    earlier.id, device.id,
                    "duplicate descriptor id {}",
                    device.id
                );
                for &wpid in device.wpids {
                    assert!(
                        !earlier.wpids.contains(&wpid),
                        "duplicate WPID {wpid:#06x} on {} and {}",
                        earlier.id,
                        device.id
                    );
                }
                for &usb_pid in device.usb_pids {
                    assert!(
                        !earlier.usb_pids.contains(&usb_pid),
                        "duplicate USB PID {usb_pid:#06x} on {} and {}",
                        earlier.id,
                        device.id
                    );
                }
                for &bt_pid in device.bluetooth_pids {
                    assert!(
                        !earlier.bluetooth_pids.contains(&bt_pid),
                        "duplicate Bluetooth PID {bt_pid:#06x} on {} and {}",
                        earlier.id,
                        device.id
                    );
                }
                for &mid in device.options_model_ids {
                    assert!(
                        !mid.is_empty() && !mid.starts_with("0x") && !mid.starts_with('0'),
                        "unnormalized options_model_id {mid:?} on {}",
                        device.id
                    );
                    assert!(
                        mid.bytes().all(|b| !b.is_ascii_uppercase()),
                        "uppercase character in options_model_id {mid:?} on {}",
                        device.id
                    );
                    assert!(
                        !earlier.options_model_ids.contains(&mid),
                        "duplicate options_model_id {mid:?} on {} and {}",
                        earlier.id,
                        device.id
                    );
                }
            }
        }
    }

    #[test]
    fn hidpp10_dpi_tables_roundtrip_every_entry_and_contain_defaults() {
        for table in [
            PERFORMANCE_MX_DPI_TABLE,
            ANYWHERE_MX_DPI_TABLE,
            M705_DPI_TABLE,
            M570_DPI_TABLE,
        ] {
            let default_raw = table
                .raw_for_dpi(table.default_dpi)
                .expect("default_dpi must exist in table entries");
            assert_eq!(table.dpi_for_raw(default_raw), Some(table.default_dpi));

            for &(raw, dpi) in table.entries {
                assert_eq!(table.dpi_for_raw(raw), Some(dpi));
                assert_eq!(table.raw_for_dpi(dpi), Some(raw));
            }
            assert_eq!(table.dpi_for_raw(0x00), None);
            assert_eq!(table.raw_for_dpi(9999), None);
        }
    }

    #[test]
    fn resolves_key_hidpp10_hidpp20_and_usb_hid_only_devices_and_asset_hints() {
        let perf_mx = find_by_wpid(0x101a).expect("Performance MX");
        assert_eq!(perf_mx.protocol, LegacyProtocolFamily::Hidpp10);
        assert_eq!(perf_mx.asset_model_id_hint, Some("4101a"));
        assert!(perf_mx.hidpp10_profile.is_some_and(|p| p.supports_hires_wheel));

        let k800_v1 = find_by_wpid(0x2010).expect("K800 HID++ 1.0");
        assert_eq!(k800_v1.kind, LegacyDeviceKind::Keyboard);
        assert_eq!(k800_v1.asset_model_id_hint, Some("4406e"));
        assert!(
            k800_v1
                .hidpp10_profile
                .is_some_and(|p| p.supports_illumination && p.supports_fn_swap)
        );

        let k540e = find_by_options_model_id("0x04077").expect("K540e");
        assert_eq!(k540e.asset_model_id_hint, Some("4076"));

        let mxa2_jp = find_by_options_model_id("6BBBB").expect("MX Anywhere 2 special");
        assert_eq!(mxa2_jp.asset_model_id_hint, Some("6b018"));
        assert_eq!(
            find_by_options_model_id("6b018_ext2").map(|d| d.id),
            Some("mx_anywhere_2_restage")
        );

        let k850_usb = find_by_usb_pid(LOGITECH_VENDOR_ID, 0xc080).expect("K850 USB");
        assert_eq!(k850_usb.asset_model_id_hint, Some("6b34d"));
        assert!(
            find_usb_hid_only(LOGITECH_VENDOR_ID, 0xc080).is_none(),
            "K850 USB speaks HID++ 2.0, not UsbHidOnly"
        );

        for wpid in [0x4041, 0x4060, 0x4071] {
            let mx1 = find_by_wpid(wpid).expect("MX Master Gen 1");
            assert_eq!(mx1.asset_model_id_hint, Some("6b012"));
        }

        let m500 = find_usb_hid_only(LOGITECH_VENDOR_ID, 0xc069).expect("M500 UsbHidOnly");
        assert_eq!(m500.asset_model_id_hint, Some("8c093"));
        assert_eq!(m500.kind, LegacyDeviceKind::Mouse);

        let marble =
            find_usb_hid_only(LOGITECH_VENDOR_ID, 0xc408).expect("TrackMan Marble UsbHidOnly");
        assert_eq!(marble.kind, LegacyDeviceKind::Trackball);
        assert_eq!(marble.asset_model_id_hint, None);

        let spotlight = find_by_bluetooth_pid(LOGITECH_VENDOR_ID, 0xb503).expect("Spotlight BT");
        assert_eq!(spotlight.kind, LegacyDeviceKind::Presenter);
        assert_eq!(spotlight.asset_model_id_hint, Some("6b503"));

        let k750 = find_by_wpid(0x4002).expect("K750 Solar");
        assert_eq!(k750.kind, LegacyDeviceKind::Keyboard);
        assert_eq!(k750.asset_model_id_hint, None);

        let t650 = find_by_wpid(0x4101).expect("T650 Touchpad");
        assert_eq!(t650.kind, LegacyDeviceKind::Touchpad);
        assert_eq!(t650.asset_model_id_hint, None);

        assert!(find_by_usb_pid(0xffff, 0xc069).is_none());
        assert!(find_by_bluetooth_pid(0xffff, 0xb503).is_none());
        assert!(find_by_options_model_id("   ").is_none());
        assert!(find_by_options_model_id("0x").is_none());
    }
}
