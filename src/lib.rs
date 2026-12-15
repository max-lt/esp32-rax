//! ESP32 SoC emulator: PRO_CPU and APP_CPU are rax's Xtensa interpreter with
//! the ESP32 core configuration (LX6); around them the memory map (internal
//! ROM and SRAM, RTC memories, flash through the cache MMU of each core) and
//! the peripheral models. [`machine::Esp32`] boots a flash image from the
//! internal ROM; the board talks to the chip through the peripherals.

pub mod devices;
pub mod machine;

/// Internal ROM image used when none is given: the path in `ESP32_ROM` at
/// build time, else Espressif QEMU's image next to this crate.
pub const DEFAULT_ROM: &str = match option_env!("ESP32_ROM") {
    Some(path) => path,
    None => concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../forks/qemu-espressif/pc-bios/esp32-v3-rom.bin"
    ),
};
