mod cli;
mod commands;

use anyhow::Result;
use clap::Parser;
use cli::{Cli, Commands};
use commands::{
    dsp_render::{run_analyze, run_compare, run_datasheet, run_render, run_suite_command},
    inspect_validate::{run_bench, run_fuzz, run_inspect, run_screenshot, run_validate},
    scan::run_scan,
    sweep::run_sweep_command,
};

#[global_allocator]
static GLOBAL_ALLOC: hph_rt_check::RtCheckingAllocator =
    hph_rt_check::RtCheckingAllocator(std::alloc::System);

fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Inspect {
            plugin,
            id,
            include_midi_cc,
        } => {
            run_inspect(&plugin, id.as_deref(), include_midi_cc, cli.json)?;
        }
        Commands::Validate {
            plugin,
            id,
            sample_rate,
        } => {
            run_validate(&plugin, id.as_deref(), sample_rate, cli.json)?;
        }
        Commands::Bench {
            plugin,
            id,
            blocks,
            gui,
            params,
            signal,
            amp_dbfs,
            freq,
            input_wav,
        } => {
            run_bench(
                &plugin,
                id.as_deref(),
                blocks,
                gui,
                &params,
                signal,
                amp_dbfs,
                freq,
                input_wav.as_deref(),
                cli.json,
            )?;
        }
        Commands::Render {
            plugin,
            id,
            signal,
            freq,
            amp,
            duration,
            sample_rate,
            block_size,
            input_wav,
            output_wav,
            params,
            note,
        } => {
            run_render(
                &plugin,
                id.as_deref(),
                signal,
                freq,
                amp,
                duration,
                sample_rate,
                block_size,
                input_wav,
                output_wav,
                &params,
                note,
                cli.json,
            )?;
        }
        Commands::Analyze {
            plugin,
            id,
            mode,
            sample_rate,
            freq,
            amp_dbfs,
            step_db,
            tail_sec,
            params,
            f1,
            f2,
            imd_ratio,
            imd_preset,
            sweep_param,
            points,
            sweeps,
        } => {
            run_analyze(
                &plugin,
                id.as_deref(),
                mode,
                sample_rate,
                freq,
                amp_dbfs,
                step_db,
                tail_sec,
                &params,
                f1,
                f2,
                imd_ratio,
                imd_preset,
                sweep_param.as_deref(),
                points,
                &sweeps,
                cli.json,
            )?;
        }
        Commands::Compare {
            plugin_a,
            plugin_b,
            id_a,
            id_b,
            params_a,
            params_b,
            sample_rate,
            freq,
            amp_dbfs,
            step_db,
            align_input_knee,
            input_trim_b_db,
            taper_param_a,
            taper_param_b,
            taper_points,
            input_wav,
            sweeps,
        } => {
            run_compare(
                &plugin_a,
                &plugin_b,
                id_a.as_deref(),
                id_b.as_deref(),
                &params_a,
                &params_b,
                sample_rate,
                freq,
                amp_dbfs,
                step_db,
                align_input_knee,
                input_trim_b_db,
                taper_param_a.as_deref(),
                taper_param_b.as_deref(),
                taper_points,
                input_wav.as_deref(),
                &sweeps,
                cli.json,
            )?;
        }
        Commands::Sweep { action } => {
            run_sweep_command(&action, cli.json)?;
        }
        Commands::Fuzz {
            plugin,
            id,
            iterations,
            seed,
            max_block_size,
            corrupt_state,
        } => {
            run_fuzz(
                &plugin,
                id.as_deref(),
                iterations,
                seed,
                max_block_size,
                corrupt_state,
                cli.json,
            )?;
        }
        Commands::Screenshot {
            plugin,
            id,
            output,
            warmup_ms,
            width,
            height,
        } => {
            run_screenshot(
                &plugin,
                id.as_deref(),
                &output,
                warmup_ms,
                width,
                height,
                cli.json,
            )?;
        }
        Commands::Suite { action } => {
            run_suite_command(&action)?;
        }
        Commands::Datasheet {
            plugin,
            id,
            output,
            sample_rate,
            sweep_param,
            reference,
            ref_id,
            ref_params,
            params,
        } => {
            run_datasheet(
                &plugin,
                id.as_deref(),
                &output,
                sample_rate,
                sweep_param,
                reference.as_deref(),
                ref_id.as_deref(),
                &ref_params,
                &params,
                cli.json,
            )?;
        }
        Commands::Mcp => {
            hph_mcp::run_mcp_stdio_server()?;
        }
        Commands::Scan {
            format,
            paths,
            probe,
        } => {
            run_scan(format, &paths, probe, cli.json)?;
        }
    }

    Ok(())
}
