//! Explicit private imports. The browser streams one fixed sequence of files.
//! Filenames and filesystem paths never come from the request.
use super::{Api, Failure};
use crate::{
    backtest::calibrated::{PARTS, index_input},
    domain::decode,
    storage::{Staging, Store},
    strategy::layers::Profile,
    workbench::calibrated::root,
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
};
use futures_util::TryStreamExt;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncWriteExt},
    sync::Semaphore,
};
use tokio_util::io::StreamReader;

const MAX_BYTES: u64 = 8 * 1024 * 1024 * 1024;
static IMPORTS: Semaphore = Semaphore::const_new(1);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    profile: Profile,
    sizes: [u64; 7],
}

pub(super) async fn status(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Path(id): Path<String>,
) -> Api<Json<Value>> {
    if id.len() != 64 || !id.bytes().all(|x| x.is_ascii_hexdigit()) {
        return Err(Failure::missing());
    }
    let path = root(&db, &a.workspace).join(id);
    let ready = crate::backtest::calibrated::bundle_ready(&path);
    Ok(Json(json!({"ready":ready})))
}

pub(super) async fn upload(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    headers: HeaderMap,
    body: Body,
) -> Api<Json<Value>> {
    if !a.can_write() {
        return Err(Failure(StatusCode::FORBIDDEN, "工作区只读".into()));
    }
    let slot = IMPORTS.try_acquire().map_err(|_| {
        Failure(
            StatusCode::TOO_MANY_REQUESTS,
            "正在导入另一份校准归档，请稍后再试".into(),
        )
    })?;
    let length = headers
        .get("content-length")
        .and_then(|n| n.to_str().ok())
        .and_then(|n| n.parse::<u64>().ok())
        .filter(|n| (5..=MAX_BYTES).contains(n))
        .context("请选择完整归档，大小不能超过 8 GiB")?;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(1800),
        receive(db, a, body, length),
    )
    .await
    .context("归档导入超时")??;
    drop(slot);
    Ok(Json(result))
}

async fn receive(db: Store, a: Access, body: Body, length: u64) -> Result<Value> {
    let mut reader = StreamReader::new(body.into_data_stream().map_err(std::io::Error::other));
    let len = reader.read_u32_le().await?;
    ensure!((1..=262144).contains(&len), "归档说明大小无效");
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes).await?;
    let Header { profile, sizes } = decode(&bytes)?;
    profile.validate()?;
    let total = sizes
        .iter()
        .try_fold(4 + u64::from(len), |sum, n| sum.checked_add(*n));
    ensure!(
        total == Some(length) && sizes[0] <= 16384 && sizes[1] <= 64 * 1024 * 1024,
        "归档文件大小或数量不符"
    );
    let id = profile.execution_modules.calibrated.archive.clone();
    let dest = root(&db, &a.workspace).join(&id);
    ensure!(!dest.exists(), "当前工作区已存在这份归档");
    let stage = Staging::new(&dest)?;
    for (name, size) in std::iter::once("manifest.json").chain(PARTS).zip(sizes) {
        let mut out = tokio::io::BufWriter::with_capacity(
            256 * 1024,
            File::create_new(stage.path().join(name)).await?,
        );
        let copied = tokio::io::copy(&mut (&mut reader).take(size), &mut out).await?;
        ensure!(copied == size, "归档文件不完整");
        out.flush().await?;
        out.into_inner().sync_all().await?;
    }
    ensure!(
        reader
            .read_u8()
            .await
            .is_err_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof),
        "归档包含多余数据"
    );
    let count = tokio::task::spawn_blocking(move || -> Result<_> {
        let count = index_input(&profile, stage.path())?;
        let _guard = db.write_guard()?;
        stage.publish(&dest)?;
        Ok(count)
    })
    .await??;
    Ok(json!({"archive":id,"signals":count,"ready":true}))
}
