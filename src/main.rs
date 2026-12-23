use std::process::ExitCode;

use clap::Parser;

use plumajpg::cli::{Cli, run_cli};
use plumajpg::gui::run_gui;
use plumajpg::i18n::Language;
use plumajpg::trf;

fn main() -> ExitCode {
    // Dialogs follow the system language; the window may switch it from its settings.
    Language::Auto.apply();

    // The main build uses FMA (see .cargo/config.toml). On older CPUs, hand over to the
    // compatible build shipped next to it instead of crashing with an illegal instruction.
    #[cfg(all(target_arch = "x86_64", target_feature = "fma"))]
    if !std::arch::is_x86_feature_detected!("fma") {
        return run_compatible_build();
    }

    let cli = Cli::parse();

    if cli.gui || cli.inputs.is_empty() {
        detach_own_console();
        // `--gui RUTA...` opens the window with those paths already queued.
        match run_gui(cli.inputs) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                // The console may already be gone (double click), so also show a dialog.
                let text = trf!(
                    "PlumaJPG no pudo abrir su ventana. Suele pasar con controladores de video \
                     antiguos: actualízalos e inténtalo otra vez. También puedes usar PlumaJPG \
                     desde la terminal (plumajpg.exe --help).\n\nDetalle: {err}",
                    "PlumaJPG couldn't open its window. This usually happens with old graphics \
                     drivers: update them and try again. You can also use PlumaJPG from a \
                     terminal (plumajpg.exe --help).\n\nDetails: {err}"
                );
                eprintln!("{text}");
                rfd::MessageDialog::new()
                    .set_level(rfd::MessageLevel::Error)
                    .set_title("PlumaJPG")
                    .set_description(&text)
                    .show();
                ExitCode::FAILURE
            }
        }
    } else {
        // The command line is in Spanish; keep its error messages in the same language.
        Language::Spanish.apply();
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

/// Name of the build without FMA that the release ships beside the main executable.
#[cfg(all(target_arch = "x86_64", target_feature = "fma"))]
const COMPATIBLE_EXE: &str = if cfg!(windows) {
    "plumajpg-compatible.exe"
} else {
    "plumajpg-compatible"
};

#[cfg(all(target_arch = "x86_64", target_feature = "fma"))]
fn run_compatible_build() -> ExitCode {
    let compatible = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(COMPATIBLE_EXE)))
        .filter(|path| path.is_file());
    if let Some(path) = compatible {
        return match std::process::Command::new(&path)
            .args(std::env::args_os().skip(1))
            .status()
        {
            Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
            Err(_) => ExitCode::FAILURE,
        };
    }

    let text = trf!(
        "Este procesador es anterior a 2013 y no tiene la instrucción FMA que usa esta versión \
         de PlumaJPG. Usa {COMPATIBLE_EXE}, que viene en el mismo .zip: funciona en cualquier \
         procesador, aunque más lento.",
        "This processor is older than 2013 and lacks the FMA instruction this version of \
         PlumaJPG uses. Use {COMPATIBLE_EXE}, which comes in the same package: it runs on any \
         processor, just slower."
    );
    eprintln!("{text}");
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Warning)
        .set_title("PlumaJPG")
        .set_description(&text)
        .show();
    ExitCode::FAILURE
}
