//! Bounded Parquet row groups for the tape and all detailed audit streams.
//! The schema and encoder are generated from the same field list.
use crate::{
    domain::Bar,
    engine::{Equity, Fill, Order, Signal},
};
use anyhow::{Context, Result, ensure};
use parquet::{
    basic::{Compression, ZstdLevel},
    column::writer::ColumnCloseResult,
    data_type::{BoolType, ByteArray, ByteArrayType, DoubleType, Int64Type},
    file::{
        properties::WriterProperties,
        reader::{FileReader, SerializedFileReader},
        writer::{SerializedFileWriter, SerializedRowGroupWriter},
    },
    schema::parser::parse_message_type,
};
use std::{fs::File, path::Path, sync::Arc};

const GROUP: usize = 8192;
pub(crate) trait Record: Sized {
    fn schema() -> String;
    fn encode(rows: &[Self], writer: &mut SerializedRowGroupWriter<'_, File>) -> Result<()>;
}

macro_rules! field {
    (long,$name:ident) => {
        concat!("REQUIRED INT64 ", stringify!($name), "; ")
    };
    (real,$name:ident) => {
        concat!("REQUIRED DOUBLE ", stringify!($name), "; ")
    };
    (boolean,$name:ident) => {
        concat!("REQUIRED BOOLEAN ", stringify!($name), "; ")
    };
    (json,$name:ident) => {
        field!(text, $name)
    };
    (text,$name:ident) => {
        concat!("REQUIRED BINARY ", stringify!($name), " (UTF8); ")
    };
    (opt_long,$name:ident) => {
        concat!("OPTIONAL INT64 ", stringify!($name), "; ")
    };
    (opt_real,$name:ident) => {
        concat!("OPTIONAL DOUBLE ", stringify!($name), "; ")
    };
}
macro_rules! encode {
    ($col:ident,$rows:ident,$f:ident,long) => {
        $col.typed::<Int64Type>().write_batch(
            &$rows.iter().map(|r| r.$f as i64).collect::<Vec<_>>(),
            None,
            None,
        )?
    };
    ($col:ident,$rows:ident,$f:ident,real) => {
        $col.typed::<DoubleType>().write_batch(
            &$rows.iter().map(|r| r.$f).collect::<Vec<_>>(),
            None,
            None,
        )?
    };
    ($col:ident,$rows:ident,$f:ident,boolean) => {
        $col.typed::<BoolType>().write_batch(
            &$rows.iter().map(|r| r.$f).collect::<Vec<_>>(),
            None,
            None,
        )?
    };
    ($col:ident,$rows:ident,$f:ident,json) => {{
        let bytes = $rows
            .iter()
            .map(|r| serde_json::to_vec(&r.$f).map(ByteArray::from))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        $col.typed::<ByteArrayType>()
            .write_batch(&bytes, None, None)?
    }};
    ($col:ident,$rows:ident,$f:ident,text) => {{
        let values = $rows
            .iter()
            .map(|r| {
                let text = serde_json::to_value(r.$f)?;
                Ok(ByteArray::from(text.as_str().context("枚举序列化失败")?))
            })
            .collect::<Result<Vec<_>>>()?;
        $col.typed::<ByteArrayType>()
            .write_batch(&values, None, None)?
    }};
    ($col:ident,$rows:ident,$f:ident,opt_long) => {
        optional!($col, $rows, $f, Int64Type)
    };
    ($col:ident,$rows:ident,$f:ident,opt_real) => {
        optional!($col, $rows, $f, DoubleType)
    };
}

macro_rules! optional {
    ($col:ident,$rows:ident,$f:ident,$ty:ty) => {{
        let values = $rows.iter().filter_map(|r| r.$f).collect::<Vec<_>>();
        let levels = $rows
            .iter()
            .map(|r| i16::from(r.$f.is_some()))
            .collect::<Vec<_>>();
        $col.typed::<$ty>()
            .write_batch(&values, Some(&levels), None)?
    }};
}

macro_rules! table {
    ($name:ident, $($f:ident:$kind:ident),+ $(,)?)=>{
        impl Record for $name {
            fn schema()->String {
                concat!("message ",stringify!($name)," { ",$(field!($kind,$f),)+ " }").into()
            }
            fn encode(rows:&[Self],writer:&mut SerializedRowGroupWriter<'_,File>)->Result<()> {
                $({
                    let mut col=writer.next_column()?.context("Parquet 列与结构不匹配")?;
                    encode!(col,rows,$f,$kind);
                    col.close()?;
                })+
                Ok(())
            }
        }
    }
}

table!(Bar,ts:long,visible_at:opt_long,open:real,high:real,low:real,close:real,volume:real,
       mark:opt_real,liquidity_lots:opt_long,funding_bps:opt_real);
table!(Equity,ts:long,visible_at:long,close:real,mark:real,cash:real,equity:real,
       drawdown_pct:real,long_lots:long,short_lots:long);
table!(Fill,order_id:long,signal_at:long,at:long,visible_at:long,action:text,side:text,
       reason:text,lots:long,remaining:long,units:real,price:real,fee:real,realized:real,cash:real);
table!(Signal,ts:long,visible_at:long,side:text,allowed:boolean);
pub(crate) struct Audit {
    pub ts: i64,
    pub signal: Signal,
}
table!(Audit,ts:long,signal:json);
table!(Order,id:long,signal_at:long,visible_at:long,action:text,side:text,reason:text,
       lots:long,filled:long,budget_lots:long,stop_pct:opt_real,take_pct:opt_real);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Cancelled {
    pub order_id: u64,
    pub ts: i64,
    pub visible_at: i64,
}
table!(Cancelled, order_id:long, ts:long, visible_at:long);

pub(crate) struct Table<T> {
    file: SerializedFileWriter<File>,
    buffer: Vec<T>,
}

impl<T: Record> Table<T> {
    pub fn create(path: &Path) -> Result<Self> {
        let schema = Arc::new(parse_message_type(&T::schema())?);
        let props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(ZstdLevel::try_new(3)?))
            .build();
        let file = SerializedFileWriter::new(File::create_new(path)?, schema, Arc::new(props))?;
        Ok(Self {
            file,
            buffer: vec![],
        })
    }

    pub fn push(&mut self, row: T) -> Result<()> {
        self.buffer.push(row);
        if self.buffer.len() >= GROUP {
            self.flush()?;
        }
        Ok(())
    }

    pub fn flush(&mut self) -> Result<()> {
        if !self.buffer.is_empty() {
            let mut group = self.file.next_row_group()?;
            T::encode(&self.buffer, &mut group)?;
            group.close()?;
            self.buffer.clear();
        }
        Ok(())
    }

    /// Preserve full reports when continuing a checkpoint, without re-running the old prefix.
    pub fn append_encoded(&mut self, source: &Path) -> Result<()> {
        let file = File::open(source)?;
        let reader = SerializedFileReader::new(file.try_clone()?)?;
        for group in reader.metadata().row_groups() {
            let mut target = self.file.next_row_group()?;
            for column in group.columns() {
                ensure!(column.compressed_size() >= 0, "归档块大小无效");
                target.append_column(
                    &file,
                    ColumnCloseResult {
                        bytes_written: column.compressed_size() as u64,
                        rows_written: group.num_rows() as u64,
                        metadata: column.clone(),
                        bloom_filter: None,
                        column_index: None,
                        offset_index: None,
                    },
                )?;
            }
            target.close()?;
        }
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        self.flush()?;
        self.file.into_inner()?.sync_all()?;
        Ok(())
    }
}
