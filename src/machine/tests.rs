use super::*;
use crate::devices::STRAP_SPI_BOOT;
use crate::devices::efuse::Efuse;

fn machine(flash: Vec<u8>) -> Esp32 {
    Esp32::new(Esp32Config {
        rom: Vec::new(),
        periph: PeripheralsConfig {
            flash,
            efuse: Efuse::with_mac([0x24, 0x0a, 0xc4, 0x00, 0x00, 0x01]),
            strap: STRAP_SPI_BOOT,
        },
    })
}

/// Writes `value` to the DPORT register at `off`, as a core does.
fn dport_write(m: &mut Esp32, off: u32, value: u32) {
    use rax::isa::xtensa::XtensaBus;
    m.soc.write32(bus::DPORT_BASE + off, value).unwrap();
}

#[test]
fn the_cache_maps_flash_pages_for_each_core() {
    use rax::isa::xtensa::XtensaBus;
    let mut flash = vec![0u8; 1 << 20];
    flash[0x3_0004..0x3_0008].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    let mut m = machine(flash);
    // PRO_CPU: DROM0 page 1 and IRAM0 page 0xd (0x400D_0000) on flash page 3.
    dport_write(&mut m, 0x1_0000 + 4, 3);
    dport_write(&mut m, 0x1_0000 + 4 * (64 + 0xd), 3);
    assert!(m.soc.read32(0x3f41_0004).is_err(), "cache disabled");
    dport_write(&mut m, 0x040, 1 << 3);
    assert_eq!(m.soc.read32(0x3f41_0004), Ok(0x1234_5678));
    assert_eq!(m.soc.fetch(0x400d_0004), Ok(0x1234_5678));
    // APP_CPU has its own cache and table.
    m.soc.core = 1;
    assert!(m.soc.read32(0x3f41_0004).is_err());
}

#[test]
fn the_ahb_view_reaches_the_apb_peripherals() {
    use rax::isa::xtensa::XtensaBus;
    let mut m = machine(Vec::new());
    m.soc.write32(0x6000_0000, u32::from(b'A')).unwrap();
    m.soc.write32(0x3ff4_0000, u32::from(b'B')).unwrap();
    m.soc.periph.update(TICK_HZ);
    let out: Vec<u8> = m.periph().uart[0].tx_out.drain(..).collect();
    assert_eq!(out, b"AB");
}

#[test]
fn app_cpu_runs_once_clocked_and_out_of_reset() {
    let mut m = machine(Vec::new());
    assert!(!m.app_runs());
    dport_write(&mut m, 0x030, 1);
    dport_write(&mut m, 0x02c, 1);
    dport_write(&mut m, 0x02c, 0);
    assert!(m.app_runs());
    dport_write(&mut m, 0x034, 1);
    assert!(!m.app_runs());
}
