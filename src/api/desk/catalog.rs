use super::{Api, Failure};
use crate::{
    storage::Store,
    workbench::catalog::{Catalog, LibraryUpdate},
    workspace::Access,
};
use anyhow::{Context, Result, ensure};
use axum::{
    Extension, Json,
    extract::{Query, State},
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
pub(super) struct Version {
    revision: Option<u64>,
}
fn decorate(db: &Store, a: &Access, mut c: Catalog) -> Catalog {
    c.options
        .insert("next_default".into(), json!(c.next_default()));
    let status = crate::workbench::calibration::status(db, &a.workspace, &c);
    c.options
        .insert("equivalent_profiles".into(), json!(c.equivalents()));
    c.options.insert("component_status".into(), status);
    c.options.insert(
        "source_training".into(),
        crate::workbench::calibration::provision::status(db, &a.workspace),
    );
    c.options.insert(
        "component_sources".into(),
        crate::workbench::calibration::library(db, &a.workspace),
    );
    c
}

pub(super) async fn training(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(request): Json<crate::workbench::calibration::provision::Request>,
) -> Api<Json<Value>> {
    Ok(Json(crate::workbench::calibration::provision::request(
        &db, &a, request,
    )?))
}

pub(super) async fn sources(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
) -> Json<Value> {
    use crate::workbench::calibration::{library, provision};
    Json(
        json!({"sources":library(&db,&a.workspace),"training":provision::status(&db,&a.workspace)}),
    )
}

pub(super) async fn get(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<Version>,
) -> Api<Json<Catalog>> {
    let c = Catalog::load(&db, &a, q.revision).await?;
    Ok(Json(decorate(&db, &a, c)))
}
#[derive(Deserialize)]
pub(super) struct History {
    strategy_id: Option<String>,
}
pub(super) async fn versions(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Query(q): Query<History>,
) -> Api<Json<Value>> {
    if let Some(id) = q.strategy_id {
        return Ok(Json(json!(Catalog::profile_versions(&db, &a, &id).await?)));
    }
    let items:Vec<(i64,String,i64)>=sqlx::query_as("SELECT revision,changed,created FROM desk_versions WHERE workspace=? ORDER BY revision DESC LIMIT 100")
        .bind(&a.workspace).fetch_all(&db.app).await.map_err(anyhow::Error::from)?;
    let mut rows:Vec<_>=items.into_iter().map(|(revision,changed,created)|json!({"revision":revision,"changed":changed,"created":created})).collect();
    rows.push(json!({"revision":0,"changed":"内置策略与指标"}));
    Ok(Json(json!(rows)))
}

// Unique (workspace,revision) is the compare-and-swap. A concurrent writer
// cannot overwrite the snapshot between validation and this single INSERT.
async fn commit(
    db: &Store,
    a: &Access,
    c: Catalog,
    expected: u64,
    changed: String,
) -> Api<Json<Catalog>> {
    c.commit(db, a, expected, changed)
        .await?
        .map(|c| Json(decorate(db, a, c)))
        .ok_or_else(Failure::conflict)
}

#[derive(Deserialize)]
pub(super) struct Edit {
    revision: u64,
    profile: Option<Value>,
    id: Option<String>,
    #[serde(default)]
    create_only: bool,
    paper_symbol: Option<String>,
    paper_position_mode: Option<String>,
}
impl Edit {
    fn id(&self) -> Result<String> {
        Ok(self
            .id
            .as_deref()
            .or_else(|| self.profile.as_ref()?.get("id")?.as_str())
            .context("缺少策略 ID")?
            .to_owned())
    }
}

pub(super) async fn templates(Extension(_a): Extension<Access>) -> Json<Vec<Value>> {
    Json(Catalog::templates())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ScriptRequest {
    source: String,
    #[serde(default)]
    parameters: crate::strategy::script::Parameters,
}

pub(super) async fn compile_script(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<ScriptRequest>,
) -> Api<Json<crate::strategy::script::Compiled>> {
    let catalog = Catalog::load(&db, &a, None).await?;
    Ok(Json(
        crate::strategy::script::compile(
            &input.source,
            &catalog.indicator_catalog,
            &input.parameters,
        )?
        .editable(&input.source)?,
    ))
}

pub(super) async fn source(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(profile): Json<Value>,
) -> Api<Json<Value>> {
    let catalog = Catalog::load(&db, &a, None).await?;
    let source = catalog.script_for(&profile)?;
    Ok(Json(json!({"source":source})))
}

pub(super) async fn normalize(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(p): Json<Value>,
) -> Api<Json<Value>> {
    let c = Catalog::load(&db, &a, None).await?;
    let normalized = c.editable(p)?;
    crate::workbench::profile::validate(&normalized)?;
    Ok(Json(normalized))
}

pub(super) async fn save(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Edit>,
) -> Api<Json<Catalog>> {
    let mut c = Catalog::load(&db, &a, None).await?;
    let id = input.id()?;
    c.put(input.profile.context("缺少策略")?, input.create_only)?;
    commit(&db, &a, c, input.revision, format!("保存策略 {id}")).await
}
pub(super) async fn remove(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Edit>,
) -> Api<Json<Catalog>> {
    let id = input.id()?;
    Catalog::load(&db, &a, None)
        .await?
        .delete(&db, &a, input.revision, &id)
        .await?
        .map(|c| Json(decorate(&db, &a, c)))
        .ok_or_else(Failure::conflict)
}
fn select(c: &mut Catalog, input: Edit) -> Result<String> {
    let id = input.id()?;
    if let Some(p) = input.profile {
        ensure!(p["id"] == id, "策略 ID 不符");
        c.put(p, input.create_only)?;
    }
    c.select(
        &id,
        input.paper_symbol.as_deref(),
        input.paper_position_mode,
    )?;
    Ok(id)
}
pub(super) async fn activate(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Edit>,
) -> Api<Json<Catalog>> {
    let mut c = Catalog::load(&db, &a, None).await?;
    let revision = input.revision;
    let id = select(&mut c, input)?;
    commit(&db, &a, c, revision, format!("选择策略 {id}")).await
}

#[derive(Deserialize)]
pub(super) struct Indicators {
    revision: u64,
    #[serde(flatten)]
    library: LibraryUpdate,
}

pub(super) async fn indicators(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Indicators>,
) -> Api<Json<Catalog>> {
    let mut c = Catalog::load(&db, &a, None).await?;
    c.library(input.library)?;
    commit(&db, &a, c, input.revision, "保存指标与因子组".into()).await
}
#[derive(Deserialize)]
pub(super) struct Restore {
    revision: u64,
    target: u64,
}
pub(super) async fn restore(
    State(db): State<Store>,
    Extension(a): Extension<Access>,
    Json(input): Json<Restore>,
) -> Api<Json<Catalog>> {
    let latest = Catalog::load(&db, &a, None).await?;
    if latest.revision != input.revision || input.target >= latest.revision {
        return Err(Failure::conflict());
    }
    let mut c = Catalog::load(&db, &a, Some(input.target)).await?;
    c.revision = latest.revision;
    commit(
        &db,
        &a,
        c,
        input.revision,
        format!("恢复版本 {}", input.target),
    )
    .await
}
