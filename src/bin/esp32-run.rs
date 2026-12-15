//! Runs a flash image on the ESP32 machine.
//!
//! UART0 is the console: stdin goes to its RX line, its TX line goes to stdout.
//! At the end it reports the exceptions, the unmodelled peripheral registers
//! that were touched, and the opcodes executed.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Instant;

use clap::Parser;
use esp32_rax::devices::efuse::Efuse;
use esp32_rax::devices::{PeripheralsConfig, STRAP_SPI_BOOT, TICK_HZ};
use esp32_rax::machine::{Esp32, Esp32Config, Event};
use rax::isa::xtensa::Profile;
use rax::isa::xtensa::generated::opcodes::{MNEMONICS, OPCODE_COUNT};

#[derive(Parser)]
#[command(about = "Run an ESP32 flash image")]
struct Args {
    /// Internal ROM image (esp32-v3-rom.bin).
    #[arg(long, default_value = esp32_rax::DEFAULT_ROM)]
    rom: PathBuf,
    /// Flash image (bootloader, partition table and application); an erased
    /// flash when not given.
    #[arg(long)]
    flash: Option<PathBuf>,
    /// Flash size, MB.
    #[arg(long, default_value_t = 4)]
    flash_mb: usize,
    /// Emulated seconds to run.
    #[arg(long, default_value_t = 5.0)]
    seconds: f64,
    /// Count the executed opcodes and print the profile.
    #[arg(long)]
    profile: bool,
    /// Stop at the first exception.
    #[arg(long)]
    stop_on_exception: bool,
    /// Run no faster than the wall clock, for an interactive console.
    #[arg(long)]
    realtime: bool,
}

fn main() {
    let args = Args::parse();
    let rom = std::fs::read(&args.rom).expect("ROM image");
    let mut flash = match &args.flash {
        Some(path) => std::fs::read(path).expect("flash image"),
        None => Vec::new(),
    };
    flash.resize(flash.len().max(args.flash_mb << 20), 0xff);
    let mut m = Esp32::new(Esp32Config {
        rom,
        periph: PeripheralsConfig {
            flash,
            efuse: Efuse::with_mac([0x24, 0x0a, 0xc4, 0x00, 0x00, 0x01]),
            strap: STRAP_SPI_BOOT,
        },
    });
    if args.profile {
        m.cpu.profile = Some(Box::default());
    }
    let end = (args.seconds * TICK_HZ as f64) as u64;
    let step = TICK_HZ / 100;
    let started = Instant::now();
    let mut exceptions = 0u64;
    let mut stdout = std::io::stdout();
    let (input_tx, input) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut buf) {
            if input_tx.send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    'run: while m.now < end {
        let now = m.now;
        for bytes in input.try_iter() {
            m.periph().uart[0].receive(&bytes, now);
        }
        let deadline = (m.now + step).min(end);
        while m.now < deadline {
            match m.run_until(deadline) {
                None => {}
                Some(Event::Exception {
                    core,
                    pc,
                    cause,
                    vaddr,
                }) => {
                    exceptions += 1;
                    if exceptions <= 20 {
                        eprintln!(
                            "[{:.6}] core {core}: exception {cause} at {pc:#010x} vaddr {:?}",
                            m.seconds(),
                            vaddr.map(|v| format!("{v:#010x}")),
                        );
                    }
                    if args.stop_on_exception {
                        break 'run;
                    }
                }
                Some(Event::Break { core, pc, s, t }) => {
                    eprintln!(
                        "[{:.6}] core {core}: break {s},{t} before {pc:#010x}",
                        m.seconds()
                    );
                }
                Some(Event::Reset) => eprintln!("[{:.6}] reset", m.seconds()),
            }
        }
        let console: Vec<u8> = m.periph().uart[0].tx_out.drain(..).collect();
        stdout.write_all(&console).unwrap();
        stdout.flush().unwrap();
        if args.realtime {
            let ahead = m.seconds() - started.elapsed().as_secs_f64();
            if ahead > 0.0 {
                std::thread::sleep(std::time::Duration::from_secs_f64(ahead));
            }
        }
    }
    let wall = started.elapsed().as_secs_f64();
    eprintln!(
        "\n{:.3} s emulated in {wall:.3} s: {} instructions ({:.1} MIPS), pc {:#010x} / {:#010x}, {exceptions} exceptions",
        m.seconds(),
        m.icount(),
        m.icount() as f64 / wall / 1e6,
        m.cpu.pc,
        m.app.pc,
    );
    if !m.soc.unmodelled.is_empty() {
        eprintln!("unmodelled peripheral registers (reads, writes):");
        for (addr, (r, w)) in &m.soc.unmodelled {
            eprintln!("  {addr:#010x}: {r} {w}");
        }
    }
    if let Some(p) = m.cpu.profile.as_deref() {
        print_profile(p);
    }
}

fn print_profile(p: &Profile) {
    let mut rows: Vec<(usize, u64)> = (0..OPCODE_COUNT)
        .map(|i| (i, p.executed[i]))
        .filter(|r| r.1 > 0)
        .collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1));
    eprintln!(
        "{} opcodes executed, {} undecoded words:",
        rows.len(),
        p.undecoded
    );
    for (i, n) in rows {
        let unimpl = p.unimplemented[i];
        let note = if unimpl > 0 {
            format!("  ({unimpl} unimplemented)")
        } else {
            String::new()
        };
        eprintln!("  {:<24} {n:>12}{note}", MNEMONICS[i]);
    }
}
