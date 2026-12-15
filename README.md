# esp32-rax

An ESP32 emulator: PRO_CPU and APP_CPU are
[rax](https://github.com/Georges760/rax)'s Xtensa interpreter
(`rax::isa::xtensa`) with the ESP32 core configuration (LX6), and this crate models the rest of the
chip: the memory map, the boot from the internal ROM, and the peripherals. It follows
[esp32s3-rax](https://github.com/GPTechinno/esp32s3-rax), and takes the SPI flash, UART, timer
group, register file and SHA-1 models from it.

## Building

rax is not on crates.io yet, so this crate takes it from git, by the commit named by `rev` in
`Cargo.toml`: the `feat/xtensa-esp32` branch of [max-lt/rax](https://github.com/max-lt/rax),
which adds the ESP32 instruction set (`XtensaConfig::esp32`) on top of the `feat/xtensa-esp32s3`
branch of [Georges760/rax](https://github.com/Georges760/rax).

## Running an image

```bash
cargo run --release --bin esp32-run -- --rom esp32-v3-rom.bin --flash <image from offset 0>
```

UART0 is the console: stdin goes to its RX line and its TX line goes to stdout. `--realtime`
keeps the emulation at the wall-clock pace, for an interactive console. At the end it reports the exceptions, the unmodelled registers touched and, with
`--profile`, the opcodes executed. The image starts at flash offset 0: the second-stage bootloader
is at 0x1000. The ROM image is not included: it ships with Espressif's QEMU
([espressif/qemu](https://github.com/espressif/qemu), `pc-bios/esp32-v3-rom.bin`). `--rom`
defaults to the path in `ESP32_ROM` at build time, else to
`../../forks/qemu-espressif/pc-bios/esp32-v3-rom.bin` from this crate's directory.

## Status (2026-12-15)

Claim classes as in rax's documentation policy.

| Part | Where | Claim |
|---|---|---|
| Core configuration: rax's `XtensaConfig::esp32()`, the ESP32-S3's vectors, interrupt levels and types and 64 AR registers with the ESP32 ConfigID and instruction set (the double-precision accelerator in place of PIE) | `src/machine/mod.rs` | **Implemented** |
| ESP32 machine: ROM (I-bus and D-bus views), SRAM as QEMU maps it (DRAM 0x3FFA_E000..0x4000_0000, IRAM 0x4007_0000..0x400C_0000, without the SRAM1 alias), RTC fast memory (PRO_CPU only) and slow memory, the flash windows DROM0 and IRAM0 through the cache and MMU table of each core, the AHB view (0x6000_0000) of the APB peripherals; APP_CPU released by DPORT (clock on, not stalled, out of reset); both cores running each time slice in turn; instruction-count time, WAITI fast-forward | `src/machine/` | **Implemented**; **Unit-tested** (`the_cache_maps_flash_pages_for_each_core`, `the_ahb_view_reaches_the_apb_peripherals`, `app_cpu_runs_once_clocked_and_out_of_reset`) |
| Devices: DPORT (APP_CPU control, CPU clock, cache control, MMU tables, interrupt matrix, cross-core interrupts), RTC_CNTL (reset causes, software resets, CPU stalls, SoC clock, RTC time), UART0-2 (baud-paced, thresholds, RX timeout), GPIO and IO_MUX (levels, strapping), eFuse (MAC with CRC, chip revision 3, timed read and program commands), TIMG0/1 (timers, LACT, MWDT interrupt stages, RTC calibration), SPI0/SPI1 + SPI NOR flash, SHA (SHA-1/256/384/512), RNG; read-back register files for FRC timer, the RTC peripherals and APB_CTRL | `src/devices/` | **Implemented**; register behaviour from QEMU's models and the TRM |
| Boot | `esp32-run` | **Boot-demonstrated**: the ROM prints its banner and reads an erased flash (`invalid header: 0xffffffff`); with the MicroPython v1.29.0 ESP32_GENERIC image, the ROM loads the second-stage bootloader, which checks the application's SHA-256 with the SHA accelerator and starts it |
| Application | `esp32-run` | **Boot-demonstrated**: MicroPython v1.29.0 ESP32_GENERIC starts on both cores, formats its filesystem in flash and answers on its REPL (`print(1+2)`, `machine.freq()` = 160000000, `os.listdir()` = `['boot.py']`) |
| Double-precision accelerator instructions (IllegalInstruction; their user registers work), AES, RSA, I2C, LEDC, RMT, Wi-Fi, Bluetooth, PSRAM, flash encryption, watchdog resets | - | **Unsupported** |

## Assumptions

| ID | Assumption | Basis | Dependent result | Falsification probe | Status |
|---|---|---|---|---|---|
| A1 | The ESP32's LX6 cores run on rax's interpreter for every opcode the ESP32 and the ESP32-S3 have in common | Same vectors, interrupt table and options in `core-isa.h` of both cores in Espressif QEMU | All execution | An image using an opcode whose semantics differ | retained |
| A2 | SRAM1 can be two separate memories on the D-bus and the I-bus | QEMU's ESP32 machine maps them so, and runs ESP-IDF applications | Memory map | A firmware that writes code through 0x3FFE_xxxx and runs it from 0x400B_xxxx | retained |
| A3 | An eFuse command that takes 10 us is indistinguishable from the silicon for the ROM and ESP-IDF | The ROM resets the chip when a read command reads back complete at once; QEMU takes 100 ms | eFuse model | ESP-IDF code with a timeout shorter than 10 us | retained |

## Licence

MIT (`LICENSE`), as rax and esp32s3-rax.
