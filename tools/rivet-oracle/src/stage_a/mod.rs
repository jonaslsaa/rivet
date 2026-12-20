//! Live L3 bring-up (#175). No cached captures or caller-supplied expectations.
//! Both Paper boots must close the matrix, agree and detect the controls before
//! any comparison with the dedicated server counts.
mod diff;
mod evidence;

use crate::{Error, check_boot_thread_pin, corpus, crate_dir};
use evidence::{Checkpoint, Producer};
use rivet_registry::core::ChunkPos;
use std::{collections::BTreeSet, fs, path::Path, process::Command};

fn seeds(args: &[&str]) -> Result<Vec<i64>, Error> {
    let ["--seeds", raw] = args else {
        return Err(Error::Gate(
            "usage: rivet-oracle stage-a --seeds <i64[,i64...]>".into(),
        ));
    };
    let mut seeds = Vec::new();
    for text in raw.split(',') {
        let seed = text
            .parse()
            .map_err(|_| Error::Gate(format!("invalid Stage A seed {text:?}")))?;
        if seeds.contains(&seed) {
            return Err(Error::Gate(format!("duplicate Stage A seed {seed}")));
        }
        seeds.push(seed);
    }
    Ok(seeds)
}

fn coordinates() -> Vec<ChunkPos> {
    let mut positions = corpus::Corpus::from_committed().coordinates;
    positions.sort_unstable();
    positions
        .into_iter()
        .map(|(x, z)| ChunkPos::new(x, z))
        .collect()
}

fn matrix_arg(matrix: &[ChunkPos]) -> String {
    matrix
        .iter()
        .map(|p| format!("{},{}", p.x(), p.z()))
        .collect::<Vec<_>>()
        .join(";")
}

fn paper(run: &Path, seed: i64, matrix: &[ChunkPos]) -> Result<Vec<Checkpoint>, Error> {
    let status = Command::new("bash")
        .arg(crate_dir().join("scripts/stage_a_paper.sh"))
        .arg(run)
        .arg(seed.to_string())
        .arg(matrix_arg(matrix))
        .status()?;
    match status.code() {
        Some(0) => {}
        Some(2) => {
            return Err(Error::Unverified(
                "Stage A requires patched Paper 26.2, libraries and JDK 25".into(),
            ));
        }
        _ => {
            return Err(Error::Gate(format!(
                "Paper Stage A boot failed ({status}) in {}",
                run.display()
            )));
        }
    }
    let log = fs::read_to_string(run.join("server.log"))?;
    check_boot_thread_pin(&log)?;
    let shutdown = log
        .split_once("RIVET_STAGE_A_COMPLETE")
        .and_then(|(_, tail)| tail.split_once("Stopping server"));
    if !shutdown.is_some_and(|(_, tail)| {
        tail.contains("ThreadedAnvilChunkStorage (world): All chunks are saved")
    }) {
        return Err(Error::Gate(format!(
            "incomplete Paper Stage A shutdown in {}",
            run.display()
        )));
    }
    evidence::read(run, seed, matrix, Producer::Paper)
}

fn rivet(run: &Path, seed: i64, matrix: &[ChunkPos]) -> Result<Vec<Checkpoint>, Error> {
    fs::create_dir(run)?;
    // Let Cargo select and refresh this checkout's binary even with a custom
    // target directory. The child owns a separate process and world.
    let status = Command::new(env!("CARGO"))
        .current_dir(crate_dir())
        .args([
            "run",
            "--locked",
            "--release",
            "-p",
            "rivet-server",
            "--bin",
            "rivet-server",
            "--",
            "--seed",
        ])
        .arg(seed.to_string())
        .arg("--matrix")
        .arg(matrix_arg(matrix))
        .arg("--stage-a")
        .arg(run.join("stage-a.jsonl"))
        .status()?;
    if !matches!(status.code(), Some(0 | 1)) {
        return Err(Error::Gate(format!("Stage A server failed ({status})")));
    }
    let rows = evidence::read(run, seed, matrix, Producer::Rivet)?;
    if status.success() == rows.iter().any(|row| row.error.is_some()) {
        return Err(Error::Gate(format!(
            "Stage A server exit {status} contradicts refusal records"
        )));
    }
    Ok(rows)
}

fn compare_seed(root: &Path, seed: i64, matrix: &[ChunkPos]) -> Result<usize, Error> {
    let paper_a = paper(&root.join("paper-a"), seed, matrix)?;
    let paper_b = paper(&root.join("paper-b"), seed, matrix)?;
    let twins = diff::compare(&paper_a, &paper_b)?;
    if let Some(first) = twins.first() {
        return Err(Error::Gate(format!(
            "Stage A Paper reproducibility FAIL seed={seed} chunk={} stage={} {}",
            first.pos,
            first.stage.serialization_name(),
            first.detail
        )));
    }
    println!(
        "seed={seed} Paper twins matched {}/{} checkpoints, {}/{} normalized FULL payloads",
        paper_a.len(),
        paper_b.len(),
        paper_a.iter().filter(|row| row.full.is_some()).count(),
        matrix.len()
    );
    diff::controls(seed, &paper_a, &paper_b)?;
    let actual = rivet(&root.join("rivet"), seed, matrix)?;
    let differences = diff::compare(&paper_a, &actual)?;
    let refusals = differences.iter().filter(|d| d.refused).count();
    let full = actual.iter().filter(|row| row.full.is_some()).count();
    println!(
        "seed={seed} expected={} matched={} mismatched={} refused={refusals} FULL={full}/{}",
        paper_a.len(),
        paper_a.len() - differences.len(),
        differences.len() - refusals,
        matrix.len()
    );
    let mut seen = BTreeSet::new();
    for d in &differences {
        if seen.insert((d.pos.x(), d.pos.z())) {
            println!(
                "first divergence seed={seed} chunk={} region={}.{} stage={} {}",
                d.pos,
                d.pos.get_region_x(),
                d.pos.get_region_z(),
                d.stage.serialization_name(),
                d.detail
            );
        }
    }
    Ok(differences.len())
}

pub(super) fn run_cli(args: &[&str]) -> Result<(), Error> {
    let seeds = seeds(args)?;
    let matrix = coordinates();
    let base = crate_dir().join("work/stage-a");
    fs::create_dir_all(&base)?;
    let mut failures = 0;
    for seed in seeds {
        let root = tempfile::Builder::new()
            .prefix(&format!("{seed}-"))
            .tempdir_in(&base)?
            .keep();
        println!("Stage A seed={seed} evidence={}", root.display());
        failures += compare_seed(&root, seed, &matrix)?;
    }
    if failures != 0 {
        return Err(Error::Gate(format!(
            "Stage A FAIL: {failures} divergent checkpoints, including refusals"
        )));
    }
    println!("Stage A PASS");
    Ok(())
}
