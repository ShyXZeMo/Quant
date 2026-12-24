use parquet::file::reader::{FileReader, SerializedFileReader};
use quantxzemo::{
    backtest::{run, verify},
    config::Job,
    domain::decode,
    market::archive,
};
use std::fs::{self, File};

fn sample() -> Job {
    decode(include_bytes!("../examples/rising.json")).unwrap()
}

fn assert_same_replay(full: &std::path::Path, continued: &std::path::Path) {
    verify(continued).unwrap();
    for name in ["trades", "equity", "orders", "signals", "cancelled"] {
        let read = |dir: &std::path::Path| {
            SerializedFileReader::new(File::open(dir.join(format!("{name}.parquet"))).unwrap())
                .unwrap()
        };
        let first = read(full);
        let second = read(continued);
        assert_eq!(
            first.metadata().file_metadata().num_rows(),
            second.metadata().file_metadata().num_rows()
        );
        // Row groups need not split at the same offsets. Compare decoded rows in order.
        let rows = |reader: SerializedFileReader<File>| reader.into_iter().map(Result::unwrap);
        assert!(rows(first).eq(rows(second)), "different rows in {name}");
    }
    for file in ["summary.json", "preview.json", "checkpoint.json"] {
        let a = fs::read(full.join(file)).unwrap();
        let b = fs::read(continued.join(file)).unwrap();
        assert!(a == b, "{file} differs after resume");
    }
}

#[test]
fn multiple_resumes_preserve_row_groups_and_downsampled_equity() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let mut job: Job = decode(include_bytes!("../examples/trend.json")).unwrap();
    let initial = std::mem::take(&mut job.data.bars);
    let first = initial[0].ts;
    let interval = i64::from(job.data.interval_secs);
    for i in 0..17_017 {
        let mut bar = initial[i % initial.len()];
        bar.ts = first + interval * i as i64;
        job.data.bars.push(bar);
    }
    let full = dir.join("full");
    run(&job, dir, &full, None, |_, _| Ok(())).unwrap();
    let mut resume = None;
    for n in [9_002, 16_385, job.data.bars.len()] {
        let mut prefix = job.clone();
        prefix.data.bars.truncate(n);
        let target = dir.join(n.to_string());
        run(&prefix, dir, &target, resume.as_deref(), |_, _| Ok(())).unwrap();
        resume = Some(target);
    }
    assert_same_replay(&full, resume.as_deref().unwrap());
}

#[test]
fn parquet_and_continuations_match_full_replay() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let mut job = sample();
    let full = dir.join("full");
    let target = run(&job, dir, &full, None, |_, _| Ok(())).unwrap();
    verify(&full).unwrap();
    for i in 1..=job.data.bars.len() {
        let mut first = job.clone();
        first.data.bars.truncate(i);
        let checkpoint = dir.join(format!("prefix-{i}"));
        run(&first, dir, &checkpoint, None, |_, _| Ok(())).unwrap();
        let continued = dir.join(format!("continued-{i}"));
        let result = run(&job, dir, &continued, Some(&checkpoint), |_, _| Ok(())).unwrap();
        assert_eq!(result, target);
        assert_same_replay(&full, &continued);
    }
    let archived = archive::create(
        dir,
        &job.instrument,
        job.data.interval_secs,
        job.data.bars.drain(..).map(Ok),
    )
    .unwrap();
    job.data.archive = Some(archived.id);
    let result = run(&job, dir, &dir.join("archived"), None, |_, _| Ok(())).unwrap();
    assert_eq!(target, result);
    let reader =
        SerializedFileReader::new(File::open(full.join("trades.parquet")).unwrap()).unwrap();
    assert_eq!(reader.metadata().file_metadata().num_rows(), 4);
    assert!(matches!(
        reader.metadata().row_group(0).column(0).compression(),
        parquet::basic::Compression::ZSTD(_)
    ));
}

#[test]
fn revised_inputs_tamper_cancellation_and_overwrite_do_not_publish() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let mut job = sample();
    let prior = dir.join("prior");
    let output = dir.join("result");
    run(&job, dir, &prior, None, |_, _| Ok(())).unwrap();
    assert!(run(&job, dir, &prior, None, |_, _| Ok(())).is_err());
    assert!(
        run(&job, dir, &output, None, |a, b| {
            anyhow::ensure!(a < b, "cancelled");
            Ok(())
        })
        .is_err()
    );
    assert!(!output.exists());
    job.data.bars[2].volume += 1.;
    assert!(run(&job, dir, &output, Some(&prior), |_, _| Ok(())).is_err());
    assert!(!output.exists());
    fs::write(prior.join("trades.parquet"), "broken").unwrap();
    assert!(verify(&prior).is_err());
}
