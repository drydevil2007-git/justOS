//! The smallest justOS program.

#![no_std]
#![no_main]

extern crate alloc;

use justrt::console::color::*;
use justrt::println;

justrt::main!(main);

fn main(args: &str) -> i32 {
    // Demonstrations of isolation: the system survives both.
    match args.trim() {
        "--crash" => {
            println!("writing to address 0...");
            // SAFETY: deliberately invalid; the kernel stops this program.
            unsafe { core::ptr::write_volatile(core::ptr::null_mut::<u64>(), 1) };
        }
        "--spin" => {
            println!("spinning forever; press Ctrl+C");
            loop {
                core::hint::spin_loop();
            }
        }
        "--widget" => {
            // The app's widget on the desktop (see justrt::widget): here,
            // today's date and how far the year has gone.
            let t = justrt::time::date(justrt::time::now());
            let day = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][(t.month as usize).clamp(1, 12) - 1] + t.day as u32;
            let r = justrt::widget::Widget::new("Hello")
                .icon("hand")
                .accent(0x30D158)
                .value(&alloc::format!("{:02}/{:02}", t.day, t.month))
                .caption(&alloc::format!("giorno {day} di 365"))
                .progress(day as f32 / 365.0)
                .line("Anno", &alloc::format!("{}", t.year))
                .line("Mancano", &alloc::format!("{} giorni", 365u32.saturating_sub(day)))
                .publish();
            match r {
                Ok(()) => println!("widget written: {}", justrt::app::data_file(justrt::widget::FILE)),
                Err(e) => println!("widget: {e:?}"),
            }
            return 0;
        }
        _ => {}
    }
    let t = justrt::time::date(justrt::time::now());
    println!("{ACCENT}Hello from user mode!{RESET}");
    println!("I am a program running in ring 3, in my own address space.");
    println!("Today is {:04}-{:02}-{:02}, my folder is {}.", t.year, t.month, t.day, justrt::fs::current_dir());
    let words = justrt::split_args(args);
    if !words.is_empty() {
        println!("You gave me {} argument(s):", words.len());
        for (i, w) in words.iter().enumerate() {
            println!("  {DIM}{i}{RESET} {w}");
        }
    }
    0
}
