use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use tracing::{info, warn};

use ttw_installer::{
    app::{find_manifest, run_install as run_shared_install, InstallEvent, InstallRequest},
    services::{
        normalize_game_root, DetectedGame, GameDetection, Logger, ManifestLoader, MpiExtractor,
        MpiStore,
    },
};

#[derive(Parser)]
#[command(name = "mpi_installer")]
#[command(about = "MPI Package Installer for macOS & Linux (TTW, Oblivion Decompressor, etc.)", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Install from an MPI package
    Install {
        /// Path to MPI file or extracted directory
        #[arg(short, long)]
        mpi: PathBuf,

        /// Fallout 3 installation directory
        #[arg(long)]
        fo3: Option<PathBuf>,

        /// Fallout New Vegas installation directory
        #[arg(long)]
        fnv: Option<PathBuf>,

        /// Oblivion installation directory
        #[arg(long)]
        oblivion: Option<PathBuf>,

        /// Destination directory for installation output
        #[arg(short, long)]
        dest: PathBuf,

        /// Perform a dry run (don't actually write files)
        #[arg(long, default_value = "false")]
        dry_run: bool,

        /// Skip lossy OGG Vorbis re-encoding (copy original OGG voice files losslessly)
        #[arg(long, default_value = "false")]
        no_ogg_reencode: bool,

        /// Emit newline-delimited JSON progress events on stdout (for GUI launchers)
        #[arg(long, default_value = "false")]
        progress_json: bool,
    },

    /// Extract an MPI package to a directory
    Extract {
        /// Path to MPI file
        #[arg(short, long)]
        mpi: PathBuf,

        /// Output directory
        #[arg(short, long)]
        output: PathBuf,
    },

    /// Inspect an MPI package
    Inspect {
        /// Path to MPI file or extracted directory
        #[arg(short, long)]
        mpi: PathBuf,

        /// Show detailed asset information
        #[arg(long, default_value = "false")]
        verbose: bool,

        /// Output machine-readable JSON metadata on stdout
        #[arg(long, default_value = "false")]
        json: bool,
    },

    /// Verify game installations
    Verify {
        /// Fallout 3 installation directory
        #[arg(long)]
        fo3: Option<PathBuf>,

        /// Fallout New Vegas installation directory
        #[arg(long)]
        fnv: Option<PathBuf>,

        /// Oblivion installation directory
        #[arg(long)]
        oblivion: Option<PathBuf>,
    },

    /// Auto-detect supported game installations
    Detect {
        /// Output machine-readable JSON on stdout
        #[arg(long, default_value = "false")]
        json: bool,
    },

    /// List recent installation logs
    Logs {
        /// Number of recent logs to show
        #[arg(short, long, default_value = "10")]
        count: usize,
    },
}

fn main() -> Result<()> {
    // Set up panic handler to log crashes
    std::panic::set_hook(Box::new(|panic_info| {
        let crash_log = std::env::current_exe()
            .map(|p| {
                p.parent()
                    .unwrap_or(std::path::Path::new("."))
                    .join("crash.log")
            })
            .unwrap_or_else(|_| PathBuf::from("crash.log"));

        let message = format!(
            "MPI Installer crashed!\n{}\n\nBacktrace:\n{:?}\n\n",
            panic_info,
            std::backtrace::Backtrace::capture()
        );

        // Try to write to crash log
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&crash_log)
        {
            use std::io::Write;
            let _ = file.write_all(message.as_bytes());
        }

        // Also print to stderr
        eprintln!("{}", message);
    }));

    let cli = Cli::parse();

    match cli.command {
        Commands::Install {
            mpi,
            fo3,
            fnv,
            oblivion,
            dest,
            dry_run,
            no_ogg_reencode,
            progress_json,
        } => {
            let fo3 = fo3.map(|p| normalize_game_root(&p));
            let fnv = fnv.map(|p| normalize_game_root(&p));
            let oblivion = oblivion.map(|p| normalize_game_root(&p));
            run_install(
                &mpi,
                fo3.as_deref(),
                fnv.as_deref(),
                oblivion.as_deref(),
                &dest,
                dry_run,
                no_ogg_reencode,
                progress_json,
            )
        }
        Commands::Extract { mpi, output } => run_extract(&mpi, &output),
        Commands::Inspect { mpi, verbose, json } => run_inspect(&mpi, verbose, json),
        Commands::Verify { fo3, fnv, oblivion } => {
            let fo3 = fo3.map(|p| normalize_game_root(&p));
            let fnv = fnv.map(|p| normalize_game_root(&p));
            let oblivion = oblivion.map(|p| normalize_game_root(&p));
            run_verify(fo3.as_deref(), fnv.as_deref(), oblivion.as_deref())
        }
        Commands::Detect { json } => run_detect(json),
        Commands::Logs { count } => run_logs(count),
    }
}

fn run_install(
    mpi_path: &Path,
    fo3: Option<&Path>,
    fnv: Option<&Path>,
    oblivion: Option<&Path>,
    dest: &Path,
    dry_run: bool,
    no_ogg_reencode: bool,
    progress_json: bool,
) -> Result<()> {
    if !progress_json {
        println!("=== MPI Installer ===\n");
    }

    let log_label = mpi_path
        .file_stem()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("Installation");
    let logger = Logger::init(log_label)?;
    info!("Install requested");
    info!("MPI path: {}", mpi_path.display());
    info!("Destination: {}", dest.display());
    if dry_run {
        warn!("DRY RUN MODE - No files will be written");
    }
    if no_ogg_reencode {
        info!("OGG Vorbis re-encoding disabled (--no-ogg-reencode)");
    }
    if let Some(p) = fo3 {
        info!("Fallout 3: {}", p.display());
    }
    if let Some(p) = fnv {
        info!("Fallout NV: {}", p.display());
    }
    if let Some(p) = oblivion {
        info!("Oblivion: {}", p.display());
    }

    let last_pct = AtomicU32::new(u32::MAX);
    let report = run_shared_install(
        InstallRequest {
            mpi_path: mpi_path.to_path_buf(),
            fallout3_path: fo3.map(Path::to_path_buf),
            falloutnv_path: fnv.map(Path::to_path_buf),
            oblivion_path: oblivion.map(Path::to_path_buf),
            destination_path: dest.to_path_buf(),
            dry_run,
            no_ogg_reencode,
        },
        |event| match event {
            InstallEvent::Log(message) => {
                info!("{}", message);
                if progress_json {
                    let line = serde_json::json!({"type": "log", "message": message});
                    println!("{}", line);
                    let _ = std::io::stdout().flush();
                }
            }
            InstallEvent::Progress {
                current,
                total,
                message,
            } => {
                if progress_json {
                    let prev = last_pct.load(Ordering::Relaxed);
                    if prev == u32::MAX
                        || current == 0
                        || current >= total
                        || current.saturating_sub(prev) >= 50
                    {
                        last_pct.store(current, Ordering::Relaxed);
                        let line = serde_json::json!({
                            "type": "progress",
                            "current": current,
                            "total": total,
                            "message": message,
                        });
                        println!("{}", line);
                        let _ = std::io::stdout().flush();
                    }
                } else if current == 0 || current == total || current % 1000 == 0 {
                    info!(
                        "Progress: {:.0}% - {}",
                        current as f32 / total as f32 * 100.0,
                        message
                    );
                }
            }
        },
    )?;

    logger.log_summary(
        report.assets_success,
        report.assets_failed,
        report.bsa_success,
        report.bsa_failed,
    );

    let elapsed = report.elapsed;
    let minutes = elapsed.as_secs() / 60;
    let seconds = elapsed.as_secs() % 60;

    if progress_json {
        let done = serde_json::json!({
            "type": "done",
            "package": report.package_name,
            "version": report.package_version,
            "assets_success": report.assets_success,
            "assets_failed": report.assets_failed,
            "bsa_success": report.bsa_success,
            "bsa_failed": report.bsa_failed,
            "elapsed_secs": elapsed.as_secs(),
            "log_path": logger.log_path().display().to_string(),
        });
        println!("{}", done);
        let _ = std::io::stdout().flush();
    } else {
        println!("\n=== Installation Complete ===");
        println!("Total time: {}m {}s", minutes, seconds);
        println!("Log saved to: {}", logger.log_path().display());
    }
    Ok(())
}

fn run_extract(mpi_path: &Path, output: &Path) -> Result<()> {
    println!("=== TTW MPI Extractor ===\n");

    if !MpiExtractor::is_mpi_file(mpi_path) {
        bail!("Not an MPI file: {}", mpi_path.display());
    }

    // Extract to output directory
    let extracted = MpiExtractor::extract_to_temp(mpi_path)?;

    // Move to desired location
    if output.exists() {
        bail!("Output directory already exists: {}", output.display());
    }

    if std::fs::rename(&extracted, output).is_err() {
        // Cross-device move, need to copy
        copy_dir_recursive(&extracted, output)?;
        std::fs::remove_dir_all(&extracted)?;
    }

    println!("\nExtracted to: {}", output.display());
    Ok(())
}

fn run_inspect(mpi_path: &Path, verbose: bool, json_output: bool) -> Result<()> {
    if !json_output {
        println!("=== TTW MPI Inspector ===\n");
    }

    let manifest = if MpiExtractor::is_mpi_file(mpi_path) {
        let store = MpiStore::load_quiet(mpi_path)?;
        let bytes = store
            .find_manifest_bytes()?
            .ok_or_else(|| anyhow::anyhow!("Manifest JSON not found inside MPI archive"))?;
        ManifestLoader::load_from_bytes(&bytes)?
    } else if mpi_path.is_dir() {
        let manifest_path = find_manifest(mpi_path)?;
        let bytes = std::fs::read(&manifest_path)?;
        ManifestLoader::load_from_bytes(&bytes)?
    } else {
        bail!("Invalid MPI path: {}", mpi_path.display());
    };

    let assets = ManifestLoader::parse_assets_quiet(&manifest)?;
    let ogg_reencode_count = assets.iter().filter(|a| a.op_type == 4).count();
    let required_games = ManifestLoader::required_games(&manifest);

    if json_output {
        let pkg = manifest.package.as_ref();
        let out = serde_json::json!({
            "title": pkg.and_then(|p| p.title.as_deref()).unwrap_or("Unknown"),
            "version": pkg.and_then(|p| p.version.as_deref()).unwrap_or("?"),
            "author": pkg.and_then(|p| p.author.as_deref()).unwrap_or("Unknown"),
            "required_games": required_games,
            "asset_count": assets.len(),
            "ogg_reencode_count": ogg_reencode_count,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    // Print package info
    if let Some(pkg) = &manifest.package {
        println!("Package Information:");
        println!("  Title: {}", pkg.title.as_deref().unwrap_or("Unknown"));
        println!("  Version: {}", pkg.version.as_deref().unwrap_or("?"));
        println!("  Author: {}", pkg.author.as_deref().unwrap_or("Unknown"));
        println!("  Required games: {:?}", required_games);
        println!("  Assets: {} ({} OGG re-encode ops)", assets.len(), ogg_reencode_count);
    }

    if verbose {
        println!("\nAssets (first 20):");
        for (i, asset) in assets.iter().take(20).enumerate() {
            println!(
                "  [{}] OpType:{} {} -> loc:{}",
                i, asset.op_type, asset.source_path, asset.target_loc
            );
        }
        if assets.len() > 20 {
            println!("  ... and {} more assets", assets.len() - 20);
        }
    }

    Ok(())
}

fn run_verify(fo3: Option<&Path>, fnv: Option<&Path>, oblivion: Option<&Path>) -> Result<()> {
    println!("=== Game Installation Verifier ===\n");

    let mut all_valid = true;
    let detection = if fo3.is_none() || fnv.is_none() || oblivion.is_none() {
        Some(GameDetection::detect())
    } else {
        None
    };

    if let Some(fo3_path) = fo3.or_else(|| {
        detection
            .as_ref()
            .and_then(|detected| detected_path(detected.fallout3.as_ref()))
    }) {
        println!("Checking Fallout 3: {}", fo3_path.display());
        if verify_fo3_install(fo3_path) {
            println!("  [OK] Valid Fallout 3 installation");
        } else {
            println!("  [FAIL] Invalid or incomplete Fallout 3 installation");
            all_valid = false;
        }
    }

    if let Some(fnv_path) = fnv.or_else(|| {
        detection
            .as_ref()
            .and_then(|detected| detected_path(detected.falloutnv.as_ref()))
    }) {
        println!("Checking Fallout New Vegas: {}", fnv_path.display());
        if verify_fnv_install(fnv_path) {
            println!("  [OK] Valid Fallout New Vegas installation");
        } else {
            println!("  [FAIL] Invalid or incomplete Fallout New Vegas installation");
            all_valid = false;
        }
    }

    if let Some(oblivion_path) = oblivion.or_else(|| {
        detection
            .as_ref()
            .and_then(|detected| detected_path(detected.oblivion.as_ref()))
    }) {
        println!("Checking Oblivion: {}", oblivion_path.display());
        if verify_oblivion_install(oblivion_path) {
            println!("  [OK] Valid Oblivion installation");
        } else {
            println!("  [FAIL] Invalid or incomplete Oblivion installation");
            all_valid = false;
        }
    }

    if all_valid {
        println!("\nAll specified installations are valid!");
        Ok(())
    } else {
        bail!("Some installations are invalid")
    }
}

fn detected_path(game: Option<&DetectedGame>) -> Option<&Path> {
    game.map(|game| game.path.as_path())
}

fn run_detect(json_output: bool) -> Result<()> {
    let detected = GameDetection::detect();

    if json_output {
        let to_json = |g: Option<&DetectedGame>| {
            g.map(|d| {
                serde_json::json!({
                    "path": d.path.display().to_string(),
                    "source": d.source,
                })
            })
        };
        let out = serde_json::json!({
            "fallout3": to_json(detected.fallout3.as_ref()),
            "falloutnv": to_json(detected.falloutnv.as_ref()),
            "oblivion": to_json(detected.oblivion.as_ref()),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!("=== Game Auto-Detection ===\n");

    print_detected_game("Fallout 3", detected.fallout3.as_ref());
    print_detected_game("Fallout New Vegas", detected.falloutnv.as_ref());
    print_detected_game("Oblivion", detected.oblivion.as_ref());

    if detected.detected_count() == 0 {
        println!("\nNo supported games detected.");
        println!("Manual install paths can still be provided with --fo3, --fnv, and --oblivion.");
    }

    Ok(())
}

fn print_detected_game(label: &str, game: Option<&DetectedGame>) {
    match game {
        Some(game) => println!(
            "  [OK] {}: {} ({})",
            label,
            game.path.display(),
            game.source
        ),
        None => println!("  [--] {}: not found", label),
    }
}

fn verify_fo3_install(path: &Path) -> bool {
    // Check for essential Fallout 3 files
    let required = [
        "Data/Fallout3.esm",
        "Data/Fallout - Meshes.bsa",
        "Data/Fallout - Textures.bsa",
        "Data/Fallout - Voices.bsa",
    ];

    for file in required {
        let file_path = path.join(file);
        if !file_path.exists() {
            // Try lowercase
            let lower_path = path.join(file.to_lowercase());
            if !lower_path.exists() {
                return false;
            }
        }
    }

    true
}

fn verify_fnv_install(path: &Path) -> bool {
    // Check for essential FNV files
    let required = [
        "Data/FalloutNV.esm",
        "Data/Fallout - Meshes.bsa",
        "Data/Fallout - Textures.bsa",
        "Data/Fallout - Voices1.bsa",
    ];

    for file in required {
        let file_path = path.join(file);
        if !file_path.exists() {
            // Try lowercase
            let lower_path = path.join(file.to_lowercase());
            if !lower_path.exists() {
                return false;
            }
        }
    }

    true
}

fn verify_oblivion_install(path: &Path) -> bool {
    // Check for essential Oblivion files
    let required = [
        "Data/Oblivion.esm",
        "Data/Oblivion - Meshes.bsa",
        "Data/Oblivion - Textures - Compressed.bsa",
    ];

    for file in required {
        let file_path = path.join(file);
        if !file_path.exists() {
            // Try lowercase
            let lower_path = path.join(file.to_lowercase());
            if !lower_path.exists() {
                return false;
            }
        }
    }

    true
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;

    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let path = entry.path();
        let dest_path = dst.join(entry.file_name());

        if path.is_dir() {
            copy_dir_recursive(&path, &dest_path)?;
        } else {
            std::fs::copy(&path, &dest_path)?;
        }
    }

    Ok(())
}

fn run_logs(count: usize) -> Result<()> {
    println!("=== Recent Installation Logs ===\n");

    let logs = Logger::list_recent_logs(count)?;

    if logs.is_empty() {
        println!("No log files found.");
        println!("\nLogs are stored in: ~/.local/share/mpi_installer/logs/");
        return Ok(());
    }

    for (i, log_path) in logs.iter().enumerate() {
        let filename = log_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "?".to_string());

        // Get file size
        let size = std::fs::metadata(log_path)
            .map(|m| format_size(m.len()))
            .unwrap_or_else(|_| "?".to_string());

        println!("  [{}] {} ({})", i + 1, filename, size);
    }

    println!("\nTo view a log: cat ~/.local/share/mpi_installer/logs/<filename>");
    Ok(())
}

fn format_size(bytes: u64) -> String {
    const KB: u64 = 1024;
    const MB: u64 = KB * 1024;

    if bytes >= MB {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    } else if bytes >= KB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{} B", bytes)
    }
}
