//! Small, integrity-checked index over sorted binary data. Cache a pair of
//! adjacent pages so previous/current lookups do not thrash on the boundary.
use anyhow::{Context, Result, ensure};
use ring::digest::{self, SHA256};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const PAGE: usize = 4096;
struct Boundary {
    through: f64,
    digest: [u8; 32],
}
struct Cache<const N: usize> {
    number: usize,
    values: Vec<[f64; N]>,
}
pub(crate) struct Series<const N: usize> {
    file: File,
    pages: Vec<Boundary>,
    cache: [Cache<N>; 2],
    bytes: Vec<u8>,
    pub len: usize,
}
fn rows<const N: usize>(bytes: &[u8]) -> impl Iterator<Item = [f64; N]> + '_ {
    bytes
        .as_chunks::<8>()
        .0
        .as_chunks::<N>()
        .0
        .iter()
        .map(|fields| fields.map(f64::from_le_bytes))
}

impl<const N: usize> Series<N> {
    const ROW: usize = N * 8;
    pub fn open(
        path: &Path,
        expected: &str,
        mut valid: impl FnMut([f64; N]) -> bool,
        tick: &mut impl FnMut() -> Result<()>,
    ) -> Result<Self> {
        let mut file = File::open(path).context("缺少校准回测的行情文件")?;
        let size = usize::try_from(file.metadata()?.len())?;
        ensure!(
            size.is_multiple_of(Self::ROW) && size <= 128 * 1024 * 1024 * 1024,
            "逐笔数据长度无效"
        );
        let mut pages = Vec::new();
        let mut bytes = vec![0; Self::ROW * PAGE];
        let mut hash = digest::Context::new(&SHA256);
        let mut prior = 0.;
        for at in (0..size).step_by(bytes.len()) {
            if pages.len().is_multiple_of(128) {
                tick()?;
            }
            let count = bytes.len().min(size - at);
            let block = &mut bytes[..count];
            file.read_exact(block)?;
            hash.update(block);
            for row in rows::<N>(block) {
                ensure!(
                    row[0] >= prior && row.iter().all(|n| n.is_finite()) && valid(row),
                    "校准行情时间乱序或记录无效"
                );
                prior = row[0];
            }
            pages.push(Boundary {
                through: prior,
                digest: digest::digest(&SHA256, block).as_ref().try_into().unwrap(),
            });
        }
        ensure!(
            hex::encode(hash.finish().as_ref()) == expected,
            "校准行情文件指纹不匹配"
        );
        let cache = std::array::from_fn(|_| Cache {
            number: usize::MAX,
            values: Vec::with_capacity(PAGE),
        });
        Ok(Self {
            file,
            pages,
            bytes,
            cache,
            len: size / Self::ROW,
        })
    }
    // Only the importer creates this compact seek table. A chart rechecks
    // each touched page. A backtest always revalidates the entire archive.
    pub fn save_index(&self, path: &Path, archive: &str) -> Result<()> {
        use std::io::Write;
        let mut out = std::io::BufWriter::new(File::create_new(path)?);
        out.write_all(archive.as_bytes())?;
        out.write_all(&(self.len as u64).to_le_bytes())?;
        for entry in &self.pages {
            out.write_all(&entry.through.to_le_bytes())?;
            out.write_all(&entry.digest)?;
        }
        out.flush()?;
        out.get_ref().sync_all()?;
        Ok(())
    }
    pub fn indexed(path: &Path, index: &Path, archive: &str) -> Result<Self> {
        let file = File::open(path)?;
        let mut input = std::io::BufReader::new(File::open(index)?);
        let mut header = [0u8; 72];
        input.read_exact(&mut header)?;
        let len = usize::try_from(u64::from_le_bytes(header[64..].try_into()?))?;
        ensure!(
            header[..64] == *archive.as_bytes()
                && len.checked_mul(Self::ROW) == Some(usize::try_from(file.metadata()?.len())?)
                && len <= 8 * 1024 * 1024 * 1024 / Self::ROW,
            "归档图表索引与文件不匹配"
        );
        let mut pages = Vec::with_capacity(len.div_ceil(PAGE));
        for _ in 0..len.div_ceil(PAGE) {
            let mut data = [0u8; 40];
            input.read_exact(&mut data)?;
            pages.push(Boundary {
                through: f64::from_le_bytes(data[..8].try_into()?),
                digest: data[8..].try_into()?,
            });
        }
        let cache = std::array::from_fn(|_| Cache {
            number: usize::MAX,
            values: Vec::with_capacity(PAGE),
        });
        Ok(Self {
            file,
            pages,
            cache,
            bytes: vec![0; Self::ROW * PAGE],
            len,
        })
    }

    fn load(&mut self, page: usize) -> Result<&[[f64; N]]> {
        let slot = &mut self.cache[page % 2];
        if slot.number != page {
            let entry = self.pages.get(page).context("行情索引超出归档")?;
            let offset = page * PAGE;
            self.file
                .seek(SeekFrom::Start((offset * Self::ROW) as u64))?;
            let bytes = &mut self.bytes[..(self.len - offset).min(PAGE) * Self::ROW];
            self.file.read_exact(bytes)?;
            ensure!(
                digest::digest(&SHA256, bytes).as_ref() == entry.digest.as_ref(),
                "回测期间行情已被修改"
            );
            slot.values.clear();
            slot.values.extend(rows::<N>(bytes));
            slot.number = page;
        }
        Ok(&slot.values)
    }
    pub fn row(&mut self, i: usize) -> Result<[f64; N]> {
        ensure!(i < self.len, "所需行情超出归档");
        Ok(self.load(i / PAGE)?[i % PAGE])
    }
    fn partition(&mut self, test: impl Fn(f64) -> bool) -> Result<usize> {
        let page = self.pages.partition_point(|p| test(p.through));
        if page == self.pages.len() {
            return Ok(self.len);
        }
        Ok(page * PAGE + self.load(page)?.partition_point(|row| test(row[0])))
    }
    pub fn lower(&mut self, t: f64) -> Result<usize> {
        self.partition(|at| at < t)
    }
    pub fn upper(&mut self, t: f64) -> Result<usize> {
        self.partition(|at| at <= t)
    }
    pub fn known(&mut self, t: f64) -> Result<[f64; N]> {
        let i = self
            .upper(t)?
            .checked_sub(1)
            .context("缺少决策时点之前的行情")?;
        self.row(i)
    }
}
