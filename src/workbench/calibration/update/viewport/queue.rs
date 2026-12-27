//! Persist only bounded, validated viewport requests. A restart retries the
//! last incomplete chunk. A newer request for the same window extends it.
use super::{
    Access, Catalog, Job, Lane, Path, Result, Source, Store, archive, decode, ensure, home, replay,
};
use crate::{domain::valid_id, exchange::venue::Venue, storage::write_json};
use std::{fs, path::PathBuf, time::Duration};
use tokio::sync::Notify;
use uuid::Uuid;

static WAKE: Notify = Notify::const_new();
const MAX: usize = 32;
const FILE: &str = "windows.json";
fn directory(root: &Path) -> PathBuf {
    root.join("cache/chart-v1")
}
fn pending(folder: &Path) -> Result<Vec<Job>> {
    let path = folder.join(FILE);
    if !path.try_exists()? {
        return Ok(vec![]);
    }
    let jobs: Vec<Job> = decode(&home::read(&path, 65536)?)?;
    ensure!(
        jobs.len() <= MAX
            && jobs.iter().all(|j| valid_id(&j.id)
                && j.key.len() == 64
                && j.key.bytes().all(|b| b.is_ascii_hexdigit())
                && j.venue.parse::<Venue>().is_ok_and(|v| v.id() == j.venue)
                && j.start > 0
                && j.start < j.end
                && j.end <= 253402300799),
        "预览任务无效"
    );
    Ok(jobs)
}
fn save(path: &Path, data: &impl serde::Serialize) -> Result<()> {
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    let result = write_json(&tmp, data).and_then(|_| Ok(fs::rename(&tmp, path)?));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}
fn edit(root: &Path, change: impl FnOnce(&mut Vec<Job>)) -> Result<bool> {
    let folder = directory(root);
    fs::create_dir_all(&folder)?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .read(true)
        .open(folder.join("windows.lock"))?;
    fs2::FileExt::lock_exclusive(&file)?;
    let mut jobs = pending(&folder)?;
    let prior = jobs.clone();
    change(&mut jobs);
    if jobs == prior {
        return Ok(false);
    }
    save(&folder.join(FILE), &jobs)?;
    Ok(true)
}
pub(super) fn request(root: &Path, jobs: Vec<Job>) -> Result<()> {
    if edit(root, |queue| {
        for mut job in jobs.into_iter().rev() {
            if let Some(index) = queue.iter().position(|old| old.same(&job)) {
                let prior = &queue[index];
                if prior.end >= job.end && prior.id == job.id {
                    continue;
                }
                job.end = job.end.max(prior.end);
                queue.remove(index);
            }
            queue.insert(0, job);
        }
        queue.truncate(MAX);
    })? {
        WAKE.notify_waiters();
    }
    Ok(())
}
pub(super) fn delayed(folder: &Path, now: i64) -> Option<i64> {
    home::read(&folder.join("retry.json"), 1024)
        .ok()
        .and_then(|raw| decode::<i64>(&raw).ok())
        .filter(|at| *at > now && *at <= now.saturating_add(7 * 86400))
}

async fn process(db: &Store, workspace: String, background: bool) -> Result<bool> {
    let root = home::root(db, &workspace)?;
    let queue = pending(&directory(&root))?;
    let now = chrono::Utc::now().timestamp();
    let Some(job) = queue.into_iter().find(|j| {
        matches!(j.lane, Lane::Earlier | Lane::Market) == background
            && delayed(&j.folder(&root), now).is_none()
    }) else {
        return Ok(false);
    };
    let access = Access {
        workspace,
        role: "editor".into(),
    };
    let catalog = Catalog::load(db, &access, None).await?;
    let signals = crate::workbench::calibrated::root(db, &access.workspace);
    let source = catalog
        .find(&job.id)
        .and_then(|p| Source::local(&root, &signals, p).ok());
    let folder = job.folder(&root);
    let stale = folder.join("retry.json");
    let done = if let Some(src) = source
        && archive::key(&src.program, &src.bundle)? == job.key
        && Job::plan(&src, &job.venue, job.start, job.end, now)?
            .iter()
            .any(|p| p == &job)
    {
        fs::create_dir_all(&folder)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(folder.join("run.lock"))?;
        if fs2::FileExt::try_lock_exclusive(&file).is_err() {
            return Ok(false);
        }
        match replay::step(db, &access, src, &job, &folder, now).await {
            Ok(finished) => {
                let _ = fs::remove_file(stale);
                finished
            }
            Err(e) => {
                let wait =
                    if let Some(limit) = e.downcast_ref::<crate::market::collector::Throttled>() {
                        // Preserve Retry-After across restarts and avoid doing
                        // unrelated work just to hit the same paused endpoint.
                        limit.remaining().clamp(1, 604800) as i64
                    } else if job.lane == Lane::Tail && now - job.end < 120 {
                        5
                    } else {
                        120
                    };
                save(&stale, &(chrono::Utc::now().timestamp() + wait))?;
                eprintln!("图表历史补算暂缓 ({:?}) {e:#}", job.lane);
                return Ok(true);
            }
        }
    } else {
        true
    };
    // Do not drop a request extended or replaced while the chunk ran.
    edit(&root, |q| {
        // Round-robin long ranges. A just-opened window or a different
        // symbol need not wait for all seven days of the previous job.
        if let Some(i) = q.iter().position(|j| j == &job) {
            let pending = q.remove(i);
            if !done {
                q.push(pending);
            }
        }
    })?;
    Ok(true)
}

async fn lane(db: &Store, background: bool) {
    loop {
        let mut active = false;
        if let Ok(names) = sqlx::query_scalar::<_, String>("SELECT workspace FROM accounts")
            .fetch_all(&db.auth)
            .await
        {
            for ws in names {
                match process(db, ws, background).await {
                    Ok(progress) => active |= progress,
                    Err(e) => eprintln!("预览进度稍后重试 {e:#}"),
                }
            }
        }
        let ms = match (active, background) {
            (false, _) => 3000,
            (true, false) => 180,
            (true, true) => 550,
        };
        let _ = tokio::time::timeout(Duration::from_millis(ms), WAKE.notified()).await;
    }
}
pub(in super::super) async fn worker(db: &Store) {
    tokio::join!(lane(db, false), lane(db, true));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extended_ranges_survive_a_restart_and_old_acknowledgments() -> Result<()> {
        let d = tempfile::tempdir()?;
        let root = d.path();
        let first = Job {
            id: "ABC".into(),
            key: "0".repeat(64),
            venue: "gate".into(),
            lane: Lane::Tail,
            start: 300,
            end: 600,
        };
        let mut next = first.clone();
        next.end = 1200;
        request(root, vec![first.clone(), first.clone()])?;
        request(root, vec![next.clone()])?;
        request(root, vec![first.clone()])?;
        assert!(!edit(root, |q| q.retain(|j| j != &first))?);
        let data = pending(&directory(root))?;
        assert_eq!(data, vec![next]);
        save(&directory(root).join("retry.json"), &4_500)?;
        assert_eq!(delayed(&directory(root), 1_000), Some(4_500));
        assert_eq!(delayed(&directory(root), 4_500), None);
        let mut bad = first;
        bad.venue = "../other".into();
        save(&directory(root).join(FILE), &[bad])?;
        assert!(pending(&directory(root)).is_err());
        Ok(())
    }
}
