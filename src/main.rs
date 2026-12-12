use std::process::ExitCode;

use clap::Parser;

use plumajpg::cli::{Cli, run_cli};
use plumajpg::gui::run_gui;

fn main() -> ExitCode {
    // Built with FMA enabled (see .cargo/config.toml); fail clearly on older CPUs instead of
    // crashing with an illegal-instruction error.
    #[cfg(all(target_arch = "x86_64", target_feature = "fma"))]
    if !std::arch::is_x86_feature_detected!("fma") {
        eprintln!(
            "Este procesador no tiene la instrucción FMA, necesaria para esta versión de \
             PlumaJPG (requiere Intel 2013+ / AMD 2012+). Compílala sin \
             .cargo/config.toml para usarla en este equipo."
        );
        return ExitCode::FAILURE;
    }

    let cli = Cli::parse();

    if cli.gui || cli.inputs.is_empty() {
        detach_own_console();
        // `--gui RUTA...` opens the window with those paths already queued.
        match run_gui(cli.inputs) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Error al iniciar la interfaz gráfica: {err}");
                ExitCode::FAILURE
            }
        }
    } else {
        let code = run_cli(cli);
        ExitCode::from(code as u8)
    }
}

/// The binary stays a console program so the CLI keeps working normally in a terminal (output,
/// exit codes, the shell waiting for it). When it is opened with a double click, Windows creates
/// a console window just for it; close that one so only the GUI window remains. A console that
/// is shared with a parent terminal is left alone.
#[cfg(windows)]
fn detach_own_console() {
    unsafe extern "system" {
        fn GetConsoleProcessList(process_list: *mut u32, count: u32) -> u32;
        fn FreeConsole() -> i32;
    }

    let mut processes = [0u32; 2];
    // SAFETY: the buffer is valid for `processes.len()` u32 values, both functions only touch
    // this process's console state and take no other pointers.
    unsafe {
        if GetConsoleProcessList(processes.as_mut_ptr(), processes.len() as u32) == 1 {
            FreeConsole();
        }
    }
}

#[cfg(not(windows))]
fn detach_own_console() {}
