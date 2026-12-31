use crate::ast::*;
use crate::verify::expr_ty::DeclaredTypes;
use std::collections::BTreeMap;

pub use store::SqliteStore;
pub(crate) use store::{Access, Snapshot};

/// The primary key that every durable table gets in SQLite.
const KEY_COLUMN: &str = "__key";
/// Holds the declared column types. SQLite itself has one INTEGER for `u64`, `i64`, `bool` and
/// `Key<T>`, so `PRAGMA table_info` cannot tell a change between them.
const SCHEMA_TABLE: &str = "__axiom_schema";

/// How a value of a scalar type is kept outside the interpreter: in a column, or in a request.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Codec {
    U64,
    I64,
    F64,
    Bool,
    Str,
    /// With the name of the table.
    Key(String),
}

/// The only place that decides which types can be stored. Everything else is an error here.
pub(crate) fn column_codec(ty: &TypeExpr, types: &DeclaredTypes) -> Result<Codec, String> {
    match types.resolve(ty) {
        TypeExpr::U64 => Ok(Codec::U64),
        TypeExpr::I64 => Ok(Codec::I64),
        TypeExpr::F64 => Ok(Codec::F64),
        TypeExpr::Bool => Ok(Codec::Bool),
        TypeExpr::Str => Ok(Codec::Str),
        TypeExpr::Key(table) => Ok(Codec::Key(table.clone())),
        TypeExpr::Unit
        | TypeExpr::Fn { .. }
        | TypeExpr::Named(_)
        | TypeExpr::Typestate(..)
        | TypeExpr::Union(_)
        | TypeExpr::Secret(..)
        | TypeExpr::Tainted(_) => Err(format!(
            "unsupported type `{}`: only u64, i64, f64, bool, str and Key<T> can be used",
            ty.display()
        )),
    }
}

impl Codec {
    /// The declared type behind aliases and wrappers.
    pub(crate) fn name(&self) -> String {
        match self {
            Codec::U64 => "u64".into(),
            Codec::I64 => "i64".into(),
            Codec::F64 => "f64".into(),
            Codec::Bool => "bool".into(),
            Codec::Str => "str".into(),
            Codec::Key(table) => format!("Key<{table}>"),
        }
    }

    /// The type that a client of the server uses for these values. A key is a number there.
    pub(crate) fn ty(&self) -> TypeExpr {
        match self {
            Codec::U64 | Codec::Key(_) => TypeExpr::U64,
            Codec::I64 => TypeExpr::I64,
            Codec::F64 => TypeExpr::F64,
            Codec::Bool => TypeExpr::Bool,
            Codec::Str => TypeExpr::Str,
        }
    }

    fn sql_type(&self) -> &'static str {
        match self {
            Codec::U64 | Codec::I64 | Codec::Bool | Codec::Key(_) => "INTEGER",
            Codec::F64 => "REAL",
            Codec::Str => "TEXT",
        }
    }
}

struct Column<'m> {
    name: &'m str,
    ty: &'m TypeExpr,
    codec: Codec,
    /// The declared name of the table of a `Key`, if that table is not stored and no table of the
    /// module has that name now.
    #[cfg_attr(not(feature = "sqlite"), expect(dead_code))]
    old_target: Option<&'m str>,
}

struct DurableTable<'m> {
    name: &'m str,
    /// The name in the source, which older versions stored for a table of an imported module.
    #[cfg_attr(not(feature = "sqlite"), expect(dead_code))]
    declared: &'m str,
    columns: Vec<Column<'m>>,
}

/// The durable tables of `m`, if SQLite can keep all of them apart and store every column.
fn durable_tables(m: &Module) -> Result<Vec<DurableTable<'_>>, String> {
    // `u32` and the like are aliases in the standard library.
    let linked = crate::stdlib::with_referenced_stdlib(m);
    let types = DeclaredTypes::of(&linked);
    let all: BTreeMap<&str, &TableDef> = m
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Table(t) => Some((t.name.as_str(), t)),
            _ => None,
        })
        .collect();
    let mut tables = Vec::new();
    // SQLite ignores the case of names.
    let mut seen = BTreeMap::from([(SCHEMA_TABLE.to_string(), SCHEMA_TABLE)]);
    for item in &m.items {
        let Item::Table(t) = item else { continue };
        if !t.durable {
            continue;
        }
        if let Some(other) = seen.insert(t.name.to_ascii_lowercase(), &t.name) {
            return Err(format!(
                "durable table `{}` has the same name in SQLite as table `{other}`, because SQLite ignores case",
                t.name
            ));
        }
        let mut columns = Vec::new();
        let mut names = BTreeMap::from([(KEY_COLUMN.to_string(), KEY_COLUMN)]);
        for f in &t.fields {
            if let Some(other) = names.insert(f.name.to_ascii_lowercase(), &f.name) {
                return Err(format!(
                    "column `{}` of durable table `{}` has the same name in SQLite as column `{other}`, because SQLite ignores case",
                    f.name, t.name
                ));
            }
            let codec = column_codec(&f.ty, &types).map_err(|e| {
                format!("column `{}` of durable table `{}` has {e}", f.name, t.name)
            })?;
            let old_target = match &codec {
                Codec::Key(table) => all.get(table.as_str()).filter(|t| !t.durable),
                _ => None,
            };
            let old_target = old_target.map(|t| t.declared.as_str());
            columns.push(Column {
                name: &f.name,
                ty: &f.ty,
                codec,
                old_target: old_target.filter(|old| !all.contains_key(old)),
            });
        }
        tables.push(DurableTable {
            name: &t.name,
            declared: &t.declared,
            columns,
        });
    }
    Ok(tables)
}

/// Whether SQLite can store the durable tables of `m`. Needs no database, so that none is created
/// for a module that is refused.
pub(crate) fn validate_module_schema(m: &Module) -> Result<(), String> {
    durable_tables(m).map(|_| ())
}

/// The DDL for the durable tables of `m`. If they cannot be stored, it is a statement that SQLite
/// rejects, with the reason in a comment: `axiom split` writes this text to a file.
pub fn generate_schema_sql(m: &Module) -> String {
    match durable_tables(m) {
        Ok(tables) => schema_sql(&m.name, &tables),
        Err(e) => format!("-- ERROR: {e}\nINVALID AXIOM SCHEMA;\n"),
    }
}

fn schema_sql(module: &str, tables: &[DurableTable]) -> String {
    if tables.is_empty() {
        return String::new();
    }
    let mut out =
        format!("-- Auto-generated by Axiom Durable Storage Compiler (module `{module}`)\n");
    for t in tables {
        out.push_str(&create_table_sql(t));
    }
    out
}

fn create_table_sql(t: &DurableTable) -> String {
    let mut col_defs = vec![format!("    {KEY_COLUMN} INTEGER PRIMARY KEY")];
    for c in &t.columns {
        let policy_comment = if c.ty.is_secret() {
            " /* Policy: Secret - server-only */"
        } else {
            ""
        };
        col_defs.push(format!(
            "    \"{}\" {} NOT NULL{}",
            c.name,
            c.codec.sql_type(),
            policy_comment
        ));
    }
    format!(
        "CREATE TABLE IF NOT EXISTS \"{}\" (\n{}\n);\n",
        t.name,
        col_defs.join(",\n")
    )
}

#[cfg(not(feature = "sqlite"))]
mod store {
    use crate::ast::Module;
    use crate::runtime::{Value, VirtualWorld};
    use std::convert::Infallible;
    use std::path::Path;

    /// Without SQLite no store can be opened, so no method of an open one can run.
    pub struct SqliteStore(Infallible);
    pub(crate) struct Snapshot(Infallible);

    pub(crate) enum Access {
        Read,
        Write,
    }

    impl SqliteStore {
        pub fn open(_path: &Path) -> Result<Self, String> {
            Err("SQLite persistence is disabled; rebuild axiom with `--features sqlite`".into())
        }

        pub fn exec(&self, _sql: &str) -> Result<(), String> {
            match self.0 {}
        }

        pub fn ensure_schema(&self, _m: &Module) -> Result<String, String> {
            match self.0 {}
        }

        pub fn load_into_world(
            &self,
            _m: &Module,
            _world: &mut VirtualWorld,
        ) -> Result<usize, String> {
            match self.0 {}
        }

        pub fn sync_from_world(&self, _m: &Module, _world: &VirtualWorld) -> Result<usize, String> {
            match self.0 {}
        }

        pub fn keys_from_world(&self, _v: &mut Value) -> Result<(), String> {
            match self.0 {}
        }

        pub(crate) fn with_schema<T>(
            &self,
            _m: &Module,
            _work: impl FnOnce() -> Result<T, String>,
        ) -> Result<T, String> {
            match self.0 {}
        }

        pub(crate) fn transaction<T>(
            &self,
            _access: Access,
            _work: impl FnOnce() -> Result<T, String>,
        ) -> Result<T, String> {
            match self.0 {}
        }

        pub(crate) fn load(&self, _m: &Module, _w: &mut VirtualWorld) -> Result<Snapshot, String> {
            match self.0 {}
        }

        pub(crate) fn write_changes(
            &self,
            _m: &Module,
            _world: &VirtualWorld,
            _old: &Snapshot,
        ) -> Result<usize, String> {
            match self.0 {}
        }
    }

    impl Snapshot {
        pub(crate) fn row_count(&self) -> usize {
            match self.0 {}
        }

        pub(crate) fn is_changed(&self, _m: &Module, _w: &VirtualWorld) -> Result<bool, String> {
            match self.0 {}
        }

        pub(crate) fn key_to_world(&mut self, _v: &mut Value) {
            match self.0 {}
        }

        pub(crate) fn keys_from_world(&self, _v: &mut Value) -> Result<(), String> {
            match self.0 {}
        }
    }
}

#[cfg(feature = "sqlite")]
mod store {
    use super::{
        Codec, Column, DurableTable, KEY_COLUMN, SCHEMA_TABLE, create_table_sql, durable_tables,
        schema_sql,
    };
    use crate::ast::{Module, TypeExpr};
    use crate::runtime::{Value, VirtualWorld};
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet};
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int, c_void};
    use std::path::Path;

    #[repr(C)]
    struct Sqlite3 {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct Sqlite3Stmt {
        _private: [u8; 0],
    }

    const SQLITE_OK: c_int = 0;
    const SQLITE_ROW: c_int = 100;
    const SQLITE_DONE: c_int = 101;
    const SQLITE_INTEGER: c_int = 1;
    const SQLITE_FLOAT: c_int = 2;
    const SQLITE_TEXT: c_int = 3;
    const SQLITE_BLOB: c_int = 4;

    /// How long a connection waits for a lock that another one holds.
    const BUSY_TIMEOUT_MS: c_int = 10_000;

    unsafe extern "C" {
        fn sqlite3_open(filename: *const c_char, pp_db: *mut *mut Sqlite3) -> c_int;
        fn sqlite3_close(db: *mut Sqlite3) -> c_int;
        fn sqlite3_busy_timeout(db: *mut Sqlite3, ms: c_int) -> c_int;
        fn sqlite3_exec(
            db: *mut Sqlite3,
            sql: *const c_char,
            callback: Option<
                extern "C" fn(*mut c_void, c_int, *mut *mut c_char, *mut *mut c_char) -> c_int,
            >,
            arg: *mut c_void,
            errmsg: *mut *mut c_char,
        ) -> c_int;
        fn sqlite3_free(ptr: *mut c_void);
        fn sqlite3_errmsg(db: *mut Sqlite3) -> *const c_char;
        fn sqlite3_prepare_v2(
            db: *mut Sqlite3,
            z_sql: *const c_char,
            n_byte: c_int,
            pp_stmt: *mut *mut Sqlite3Stmt,
            pz_tail: *mut *const c_char,
        ) -> c_int;
        fn sqlite3_bind_int64(stmt: *mut Sqlite3Stmt, index: c_int, value: i64) -> c_int;
        fn sqlite3_bind_double(stmt: *mut Sqlite3Stmt, index: c_int, value: f64) -> c_int;
        fn sqlite3_bind_text(
            stmt: *mut Sqlite3Stmt,
            index: c_int,
            text: *const c_char,
            n_byte: c_int,
            destructor: *mut c_void,
        ) -> c_int;
        fn sqlite3_step(stmt: *mut Sqlite3Stmt) -> c_int;
        fn sqlite3_reset(stmt: *mut Sqlite3Stmt) -> c_int;
        fn sqlite3_finalize(stmt: *mut Sqlite3Stmt) -> c_int;
        fn sqlite3_column_type(stmt: *mut Sqlite3Stmt, col: c_int) -> c_int;
        fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, col: c_int) -> i64;
        fn sqlite3_column_double(stmt: *mut Sqlite3Stmt, col: c_int) -> f64;
        fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, col: c_int) -> *const u8;
        fn sqlite3_column_bytes(stmt: *mut Sqlite3Stmt, col: c_int) -> c_int;
    }

    /// A value as SQLite stores it.
    #[derive(Debug, Clone, PartialEq)]
    enum Cell {
        Int(i64),
        Real(f64),
        Text(String),
    }

    impl Cell {
        /// For messages, which must not show the value: the column can be a `Secret`.
        fn kind(&self) -> &'static str {
            match self {
                Cell::Int(_) => "an INTEGER",
                Cell::Real(_) => "a REAL",
                Cell::Text(_) => "a TEXT",
            }
        }
    }

    impl Codec {
        /// `T.insert` takes a value of any type. An integer, a `bool` or a key is stored in a column
        /// of another of these types if it fits there, and everything else is an error.
        fn encode(&self, v: &Value, keys: &Snapshot) -> Result<Cell, String> {
            let integer = match v {
                Value::U64(n) => Some(i128::from(*n)),
                Value::I64(n) => Some(i128::from(*n)),
                Value::Bool(b) => Some(i128::from(*b)),
                Value::Key(table, n) => Some(i128::from(keys.stored_key(table, *n)?)),
                _ => None,
            };
            let cell = match (self, v) {
                (Codec::Key(table), Value::Key(of, _)) if of != table => {
                    return Err(format!("the program's value is a Key<{of}>"));
                }
                (Codec::Key(_), Value::Key(..)) => integer.map(|n| Cell::Int(n as i64)),
                (Codec::Key(table), Value::U64(_) | Value::I64(_)) => {
                    let position = integer.and_then(|n| u64::try_from(n).ok());
                    // Only a real key can stand for a deleted row.
                    match position.filter(|p| !keys.is_missing(table, *p)) {
                        Some(position) => Some(Cell::Int(keys.stored_key(table, position)?)),
                        None => None,
                    }
                }
                (Codec::Key(_), _) => None,
                // SQLite has no unsigned integers. The bits are kept.
                (Codec::U64, _) => integer
                    .and_then(|n| u64::try_from(n).ok())
                    .map(|n| Cell::Int(n as i64)),
                (Codec::I64, _) => integer.and_then(|n| i64::try_from(n).ok()).map(Cell::Int),
                (Codec::Bool, _) => integer
                    .filter(|n| matches!(n, 0 | 1))
                    .map(|n| Cell::Int(n as i64)),
                (Codec::F64, Value::F64(x)) if x.is_nan() => {
                    return Err("SQLite cannot store NaN".into());
                }
                (Codec::F64, Value::F64(x)) => Some(Cell::Real(*x)),
                (Codec::F64, _) => integer
                    .filter(|n| (*n as f64) as i128 == *n)
                    .map(|n| Cell::Real(n as f64)),
                (Codec::Str, Value::Str(s)) => s.as_utf8().map(|s| Cell::Text(s.to_string())),
                (Codec::Str, _) => None,
            };
            cell.ok_or_else(|| "the program's value does not fit this type".into())
        }

        /// A `Key` comes back as it is stored. `Snapshot::key_to_world` makes it a row position.
        fn decode(&self, cell: &Cell) -> Result<Value, String> {
            Ok(match (self, cell) {
                (Codec::U64, Cell::Int(n)) => Value::U64(*n as u64),
                (Codec::I64, Cell::Int(n)) => Value::I64(*n),
                (Codec::Bool, Cell::Int(n @ (0 | 1))) => Value::Bool(*n == 1),
                (Codec::Key(table), Cell::Int(n)) => Value::Key(table.clone(), *n as u64),
                (Codec::F64, Cell::Real(x)) => Value::F64(*x),
                (Codec::Str, Cell::Text(s)) => Value::Str(s.as_str().into()),
                (
                    Codec::U64 | Codec::I64 | Codec::F64 | Codec::Bool | Codec::Str | Codec::Key(_),
                    cell,
                ) => {
                    return Err(format!(
                        "the database has {} that does not fit",
                        cell.kind()
                    ));
                }
            })
        }
    }

    /// One table as it was read, and the keys of its rows.
    ///
    /// In the interpreter a `Key<T>` is the position of a row. The keys in the database can have
    /// gaps, so the two are translated wherever a key goes in or out.
    #[derive(Debug, Clone, Default)]
    struct Loaded {
        /// The key of each position, ascending. Stays longer than `rows` after `T.clear()`.
        keys: Vec<i64>,
        /// The key of the first position after `keys`. Wider than a key, which can be the last one.
        next_key: i128,
        rows: Vec<Vec<Cell>>,
        /// Keys without a row, which are not above all others. They count down from `u64::MAX`, so
        /// that an access faults and the key is stored again as it was.
        missing: Vec<i64>,
    }

    impl Loaded {
        fn new(keys: Vec<i64>, rows: Vec<Vec<Cell>>) -> Self {
            let next_key = keys.last().map_or(0, |last| (i128::from(*last) + 1).max(0));
            Loaded {
                keys,
                next_key,
                rows,
                missing: Vec::new(),
            }
        }

        fn position(&mut self, key: i64) -> u64 {
            if let Ok(position) = self.keys.binary_search(&key) {
                return position as u64;
            }
            if i128::from(key) >= self.next_key {
                return self.keys.len() as u64 + (i128::from(key) - self.next_key) as u64;
            }
            let known = self.missing.iter().position(|k| *k == key);
            let nth = known.unwrap_or_else(|| {
                self.missing.push(key);
                self.missing.len() - 1
            });
            u64::MAX - nth as u64
        }

        fn key(&self, position: u64) -> Result<i64, String> {
            if let Some(key) = self.keys.get(position as usize) {
                return Ok(*key);
            }
            if let Some(key) = self.missing.get((u64::MAX - position) as usize) {
                return Ok(*key);
            }
            let key = self.next_key + i128::from(position) - self.keys.len() as i128;
            i64::try_from(key).map_err(|_| format!("there is no key for row {position}"))
        }

        fn same_rows(&self, other: &Loaded) -> bool {
            self.keys[..self.rows.len()] == other.keys[..other.rows.len()]
                && self.rows == other.rows
        }
    }

    /// The durable tables as they were read from the database.
    #[derive(Debug, Clone, Default)]
    pub(crate) struct Snapshot {
        tables: BTreeMap<String, Loaded>,
    }

    /// The rows of the tables that a world has.
    type EncodedRows = BTreeMap<String, Vec<Vec<Cell>>>;

    impl Snapshot {
        pub(crate) fn row_count(&self) -> usize {
            self.tables.values().map(|t| t.rows.len()).sum()
        }

        /// Turns a stored key into the one that the interpreter uses. Keys of tables that are not
        /// durable are the same on both sides.
        pub(crate) fn key_to_world(&mut self, v: &mut Value) {
            if let Value::Key(table, key) = v {
                if let Some(t) = self.tables.get_mut(table) {
                    *key = t.position(*key as i64);
                }
            }
        }

        /// The reverse of `key_to_world`, for all keys in `v`.
        pub(crate) fn keys_from_world(&self, v: &mut Value) -> Result<(), String> {
            match v {
                Value::Key(table, key) => *key = self.stored_key(table, *key)? as u64,
                Value::Struct(_, fields) | Value::Variant(_, _, fields) => {
                    for field in fields.values_mut() {
                        self.keys_from_world(field)?;
                    }
                }
                _ => {}
            }
            Ok(())
        }

        fn stored_key(&self, table: &str, position: u64) -> Result<i64, String> {
            match self.tables.get(table) {
                Some(t) => t.key(position),
                None => Ok(position as i64),
            }
        }

        fn is_missing(&self, table: &str, position: u64) -> bool {
            let missing = self.tables.get(table).map_or(0, |t| t.missing.len());
            u64::MAX - position < missing as u64
        }

        fn encode(&self, tables: &[DurableTable], w: &VirtualWorld) -> Result<EncodedRows, String> {
            let mut out = EncodedRows::new();
            for t in tables {
                let Some(rows) = w.tables.get(t.name) else {
                    continue;
                };
                let encode_row = |(position, row): (usize, &BTreeMap<String, Value>)| {
                    let encode_column = |c: &Column| {
                        row.get(c.name)
                            .ok_or_else(|| "it has no value".to_string())
                            .and_then(|v| c.codec.encode(v, self))
                            .map_err(|e| cell_error(t.name, c, &format!("row {position}"), &e))
                    };
                    t.columns.iter().map(encode_column).collect()
                };
                let rows = rows
                    .iter()
                    .enumerate()
                    .map(encode_row)
                    .collect::<Result<_, _>>()?;
                out.insert(t.name.to_string(), rows);
            }
            Ok(out)
        }

        fn differs(&self, new: &EncodedRows) -> bool {
            new.iter().any(|(name, rows)| match self.tables.get(name) {
                Some(old) => old.rows != *rows,
                None => !rows.is_empty(),
            })
        }

        /// Whether the durable tables in `world` are not the ones that were read.
        pub(crate) fn is_changed(&self, m: &Module, world: &VirtualWorld) -> Result<bool, String> {
            Ok(self.differs(&self.encode(&durable_tables(m)?, world)?))
        }

        fn replace_rows(&mut self, new: EncodedRows) -> Result<(), String> {
            for (name, rows) in new {
                let t = self.tables.entry(name).or_default();
                for position in t.keys.len()..rows.len() {
                    let key = t.key(position as u64)?;
                    t.keys.push(key);
                    t.next_key = i128::from(key) + 1;
                }
                t.rows = rows;
            }
            Ok(())
        }
    }

    /// The integer in a column that an older version made as TEXT, where SQLite turned it into its
    /// digits.
    fn parse_digits(cell: Cell) -> Result<Cell, String> {
        let number = match &cell {
            Cell::Text(s) => s.parse().ok().filter(|n: &i64| n.to_string() == *s),
            _ => None,
        };
        number
            .map(Cell::Int)
            .ok_or_else(|| format!("the database has {} that is not an integer", cell.kind()))
    }

    fn cell_error(table: &str, c: &Column, row: &str, e: &str) -> String {
        format!(
            "column `{}` ({}) of durable table `{table}`, {row}: {e}",
            c.name,
            c.codec.name()
        )
    }

    pub(crate) enum Access {
        Read,
        /// Takes the write lock at the start: what is read stays true until the commit.
        Write,
    }

    pub struct SqliteStore {
        db: *mut Sqlite3,
        /// What `load_into_world` read, for the `sync_from_world` that follows.
        loaded: RefCell<Snapshot>,
    }

    struct Statement<'s> {
        store: &'s SqliteStore,
        raw: *mut Sqlite3Stmt,
    }

    impl Statement<'_> {
        fn check(&self, rc: c_int) -> Result<(), String> {
            if rc == SQLITE_OK {
                Ok(())
            } else {
                Err(format!(
                    "sqlite bind error ({rc}): {}",
                    self.store.last_err()
                ))
            }
        }

        /// Starts the statement again with these parameters.
        fn bind<'c>(&mut self, cells: impl IntoIterator<Item = &'c Cell>) -> Result<(), String> {
            // The result of a reset repeats the error of the last step, which was reported then.
            unsafe { sqlite3_reset(self.raw) };
            for (index, cell) in (1..).zip(cells) {
                self.check(match cell {
                    Cell::Int(n) => unsafe { sqlite3_bind_int64(self.raw, index, *n) },
                    Cell::Real(x) => unsafe { sqlite3_bind_double(self.raw, index, *x) },
                    Cell::Text(s) => {
                        let len = c_int::try_from(s.len())
                            .map_err(|_| format!("a text of {} bytes is too long", s.len()))?;
                        // SQLITE_TRANSIENT: SQLite makes its own copy.
                        let transient = usize::MAX as *mut c_void;
                        unsafe {
                            sqlite3_bind_text(self.raw, index, s.as_ptr().cast(), len, transient)
                        }
                    }
                })?;
            }
            Ok(())
        }

        /// Whether there is a row.
        fn step(&mut self) -> Result<bool, String> {
            match unsafe { sqlite3_step(self.raw) } {
                SQLITE_ROW => Ok(true),
                SQLITE_DONE => Ok(false),
                rc => Err(format!(
                    "sqlite step error ({rc}): {}",
                    self.store.last_err()
                )),
            }
        }

        fn cell(&self, col: c_int) -> Result<Cell, String> {
            match unsafe { sqlite3_column_type(self.raw, col) } {
                SQLITE_INTEGER => Ok(Cell::Int(unsafe { sqlite3_column_int64(self.raw, col) })),
                SQLITE_FLOAT => Ok(Cell::Real(unsafe { sqlite3_column_double(self.raw, col) })),
                SQLITE_TEXT => {
                    let text = unsafe { sqlite3_column_text(self.raw, col) };
                    let len = unsafe { sqlite3_column_bytes(self.raw, col) };
                    if text.is_null() {
                        return Err(format!("cannot read a text: {}", self.store.last_err()));
                    }
                    let bytes = unsafe { std::slice::from_raw_parts(text, len as usize) };
                    match std::str::from_utf8(bytes) {
                        Ok(s) => Ok(Cell::Text(s.to_string())),
                        Err(_) => Err("the stored text is not valid UTF-8".into()),
                    }
                }
                SQLITE_BLOB => Err("the stored value is a BLOB".into()),
                _ => Err("the stored value is NULL".into()),
            }
        }

        fn text(&self, col: c_int) -> Result<String, String> {
            match self.cell(col)? {
                Cell::Text(s) => Ok(s),
                other => Err(format!("expected a TEXT, got {}", other.kind())),
            }
        }
    }

    impl Drop for Statement<'_> {
        fn drop(&mut self) {
            unsafe { sqlite3_finalize(self.raw) };
        }
    }

    impl SqliteStore {
        pub fn open(path: &Path) -> Result<Self, String> {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    let _ = std::fs::create_dir_all(parent);
                }
            }
            let cpath =
                CString::new(path.to_str().ok_or("invalid db path")?).map_err(|e| e.to_string())?;
            let mut db: *mut Sqlite3 = std::ptr::null_mut();
            let rc = unsafe { sqlite3_open(cpath.as_ptr(), &mut db) };
            if db.is_null() {
                return Err(format!("sqlite3_open failed with code {}", rc));
            }
            let store = SqliteStore {
                db,
                loaded: RefCell::default(),
            };
            if rc != SQLITE_OK {
                return Err(format!("sqlite3_open error ({}): {}", rc, store.last_err()));
            }
            unsafe { sqlite3_busy_timeout(store.db, BUSY_TIMEOUT_MS) };
            store.exec("PRAGMA synchronous=NORMAL;")?;
            Ok(store)
        }

        pub fn exec(&self, sql: &str) -> Result<(), String> {
            let csql = CString::new(sql).map_err(|e| e.to_string())?;
            let mut errmsg: *mut c_char = std::ptr::null_mut();
            let rc = unsafe {
                sqlite3_exec(
                    self.db,
                    csql.as_ptr(),
                    None,
                    std::ptr::null_mut(),
                    &mut errmsg,
                )
            };
            if rc != SQLITE_OK {
                let msg = if !errmsg.is_null() {
                    let s = unsafe { CStr::from_ptr(errmsg).to_string_lossy().into_owned() };
                    unsafe { sqlite3_free(errmsg as *mut c_void) };
                    s
                } else {
                    self.last_err()
                };
                return Err(format!("sqlite3_exec error ({}): {}", rc, msg));
            }
            Ok(())
        }

        fn last_err(&self) -> String {
            unsafe {
                let p = sqlite3_errmsg(self.db);
                if p.is_null() {
                    "unknown sqlite error".into()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            }
        }

        fn prepare(&self, sql: &str) -> Result<Statement<'_>, String> {
            let csql = CString::new(sql).map_err(|e| e.to_string())?;
            let mut raw: *mut Sqlite3Stmt = std::ptr::null_mut();
            let rc = unsafe {
                sqlite3_prepare_v2(self.db, csql.as_ptr(), -1, &mut raw, std::ptr::null_mut())
            };
            if rc != SQLITE_OK {
                return Err(format!(
                    "sqlite prepare error ({rc}) in `{sql}`: {}",
                    self.last_err()
                ));
            }
            Ok(Statement { store: self, raw })
        }

        /// Commits what `work` did, or none of it if it fails.
        pub(crate) fn transaction<T>(
            &self,
            access: Access,
            work: impl FnOnce() -> Result<T, String>,
        ) -> Result<T, String> {
            self.exec(match access {
                Access::Read => "BEGIN;",
                Access::Write => "BEGIN IMMEDIATE;",
            })?;
            let done = work().and_then(|v| self.exec("COMMIT;").map(|()| v));
            if done.is_err() {
                // SQLite has already rolled back after some errors, and then this one fails.
                let _ = self.exec("ROLLBACK;");
            }
            done
        }

        /// Create the durable tables of `m`, or check that the existing ones have the same columns
        /// and only rows that fit. Nothing changes on an error.
        pub fn ensure_schema(&self, m: &Module) -> Result<String, String> {
            self.with_schema(m, || Ok(()))?;
            Ok(schema_sql(&m.name, &durable_tables(m)?))
        }

        /// `ensure_schema` and `work` in one transaction: if `work` fails, the tables that were
        /// created for it are gone too.
        pub(crate) fn with_schema<T>(
            &self,
            m: &Module,
            work: impl FnOnce() -> Result<T, String>,
        ) -> Result<T, String> {
            let tables = durable_tables(m)?;
            let done = self.transaction(Access::Write, || {
                if !tables.is_empty() {
                    self.create_or_adopt(&tables)?;
                }
                work()
            })?;
            // Last, because it changes the file and cannot be rolled back. It stays that way for
            // every later connection.
            if !tables.is_empty() {
                self.exec("PRAGMA journal_mode=WAL;")?;
            }
            Ok(done)
        }

        fn create_or_adopt(&self, tables: &[DurableTable]) -> Result<(), String> {
            let has_record = self.exists(SCHEMA_TABLE)?;
            self.exec(&format!(
                "CREATE TABLE IF NOT EXISTS {SCHEMA_TABLE} (name TEXT PRIMARY KEY, columns TEXT NOT NULL);"
            ))?;
            self.check_old_names(tables, has_record)?;
            let mut unrecorded = Vec::new();
            for t in tables {
                let found = self.check_table(t, t.name, &[]).map_err(|e| {
                    format!(
                        "the database has another schema for durable table `{}`: {e}. Nothing was changed. Migrate the table or use another database",
                        t.name
                    )
                })?;
                if !found.digits.is_empty() {
                    self.rebuild(t, &found.digits)?;
                }
                if !found.recorded {
                    unrecorded.push(t);
                }
                self.exec(&create_table_sql(t))?;
            }
            // Before the record: a module that cannot read the rows must not leave its types there.
            self.read(tables)?;
            let mut record = self.prepare(&format!(
                "INSERT OR REPLACE INTO {SCHEMA_TABLE} (name, columns) VALUES (?, ?)"
            ))?;
            for t in unrecorded {
                record.bind(&[Cell::Text(t.name.into()), Cell::Text(declared(t))])?;
                record.step()?;
            }
            Ok(())
        }

        /// Whether no new table can have this name.
        fn exists(&self, name: &str) -> Result<bool, String> {
            let mut found = self.prepare(
                "SELECT 1 FROM sqlite_master WHERE name = ? COLLATE NOCASE AND type <> 'trigger'",
            )?;
            found.bind([&Cell::Text(name.into())])?;
            found.step()
        }

        /// Whether a table with exactly this name has the primary key of a durable table.
        fn is_durable(&self, name: &str) -> Result<bool, String> {
            let mut found = self.prepare(
                "SELECT 1 FROM sqlite_master AS t, pragma_table_info(t.name) AS c
                 WHERE t.type = 'table' AND t.name = ?1 AND c.name = ?2 AND c.pk > 0",
            )?;
            found.bind(&[Cell::Text(name.into()), Cell::Text(KEY_COLUMN.into())])?;
            found.step()
        }

        /// Older versions stored the table `T` of a module `lib` as `T`, not as `lib__T`. A new empty
        /// table would hide those rows. Only the user knows whether they belong to this program.
        fn check_old_names(&self, tables: &[DurableTable], has_record: bool) -> Result<(), String> {
            let mut claims: Vec<(&str, &DurableTable)> = Vec::new();
            for t in tables {
                if self.exists(t.name)? {
                    continue;
                }
                let mut names = vec![t.declared];
                if t.declared == t.name {
                    // `axiom split` writes the long names into the source of the server.
                    let ends = t.name.char_indices().map(|(at, _)| t.name.split_at(at));
                    names = ends
                        .filter(|(module, _)| module.ends_with("__"))
                        .map(|(_, name)| name)
                        .collect();
                }
                for old in names {
                    if self.is_durable(old)? {
                        claims.push((old, t));
                    }
                }
            }
            let rename = |old: &str, new: &str| {
                let mut sql = format!("ALTER TABLE \"{old}\" RENAME TO \"{new}\";");
                if has_record {
                    // The keys go on to mean the rows of the same table.
                    sql.push_str(&format!(
                        " UPDATE OR REPLACE {SCHEMA_TABLE} SET name = '{new}' WHERE name = '{old}'; UPDATE {SCHEMA_TABLE} SET columns = replace(columns, ': Key<{old}>', ': Key<{new}>');"
                    ));
                }
                sql
            };
            let create = |claims: &[&(&str, &DurableTable, Option<String>)]| {
                let new: BTreeMap<&str, &DurableTable> =
                    claims.iter().map(|(_, t, _)| (t.name, *t)).collect();
                let sql: String = new.values().map(|t| create_table_sql(t)).collect();
                sql.split_whitespace().collect::<Vec<_>>().join(" ")
            };
            let owner = |old: &str| tables.iter().find(|t| t.name == old);
            // With the reason why the columns do not fit.
            let mut found_claims = Vec::new();
            for (old, t) in &claims {
                let problem = self.check_table(t, old, &claims).err();
                let of_entry = owner(old).filter(|o| o.name == o.declared);
                let is_of_entry =
                    of_entry.is_some_and(|o| self.check_table(o, old, &claims).is_ok());
                if problem.is_none() || !is_of_entry {
                    found_claims.push((*old, *t, problem));
                }
            }
            for (old, t, problem) in &found_claims {
                // Whoever makes one of the new tables gives up the old rows of all its names.
                let mut names = BTreeSet::from([*old]);
                let mut new = BTreeSet::from([t.name]);
                let related = loop {
                    let related: Vec<_> = found_claims
                        .iter()
                        .filter(|(name, t, _)| names.contains(name) || new.contains(t.name))
                        .collect();
                    let known = (names.len(), new.len());
                    names.extend(related.iter().map(|(name, ..)| *name));
                    new.extend(related.iter().map(|(_, t, _)| t.name));
                    if known == (names.len(), new.len()) {
                        break related;
                    }
                };
                if owner(old).is_none() && related.len() == 1 && problem.is_none() {
                    continue;
                }
                let choices = related.iter().map(|(old, t, problem)| match problem {
                    None => format!(
                        "If the rows of `{old}` belong to `{}`, run `BEGIN; {} COMMIT;`",
                        t.name,
                        rename(old, t.name)
                    ),
                    Some(e) => format!(
                        "If the rows of `{old}` belong to `{}`, change the columns first, because `{old}` has another schema: {e}",
                        t.name
                    ),
                });
                let choices: Vec<String> = choices.collect();
                let other = owner(old).map_or("another table".into(), |t| {
                    let module = t.name.strip_suffix(t.declared).unwrap_or_default();
                    match module.strip_suffix("__") {
                        Some(module) => format!("table `{}` of module `{module}`", t.declared),
                        None => format!("table `{}` of the program itself", t.declared),
                    }
                });
                return Err(format!(
                    "the durable table `{old}` can be from an older version, which stored a table without the name of its module. Nothing was changed. {}. If they belong to {other}, run `{}`",
                    choices.join(". "),
                    create(&related)
                ));
            }
            if found_claims.is_empty() {
                return Ok(());
            }
            let (mut found, mut sql) = (Vec::new(), String::new());
            for (old, new, _) in &found_claims {
                found.push(format!("`{}` as `{old}`", new.name));
                sql.push_str(&rename(old, new.name));
                sql.push(' ');
            }
            Err(format!(
                "an older version stored durable table {}. Nothing was changed. To keep the rows, run `BEGIN; {sql}COMMIT;`. If they belong to another program, run `{}` to start without them",
                found.join(", "),
                create(&found_claims.iter().collect::<Vec<_>>())
            ))
        }

        /// What is there of the table under the name `table`, if `t` can take it over once its rows are
        /// checked. `claims` has the old names of tables that a rename would give to the module.
        fn check_table(
            &self,
            t: &DurableTable,
            table: &str,
            claims: &[(&str, &DurableTable)],
        ) -> Result<Found, String> {
            let mut out = Found::default();
            let name = Cell::Text(table.into());
            let mut existing = self.prepare(
                "SELECT name, type FROM sqlite_master
                 WHERE name = ? COLLATE NOCASE AND type IN ('table', 'view')",
            )?;
            existing.bind([&name])?;
            if !existing.step()? {
                return Ok(out);
            }
            let (found, kind) = (existing.text(0)?, existing.text(1)?);
            if found != table || kind != "table" {
                return Err(format!("it has a {kind} `{found}`"));
            }
            let mut record = self.prepare(&format!(
                "SELECT columns FROM {SCHEMA_TABLE} WHERE name = ?"
            ))?;
            record.bind([&name])?;
            let recorded = if record.step()? {
                Some(record.text(0)?)
            } else {
                None
            };

            let mut stored = BTreeMap::new();
            let mut info = self.prepare("SELECT name, type, pk FROM pragma_table_info(?)")?;
            info.bind([&name])?;
            while info.step()? {
                let ty = info.text(1)?.to_ascii_uppercase();
                stored.insert(info.text(0)?, (ty, info.cell(2)? != Cell::Int(0)));
            }
            let check = |column: &str, ty: &str, is_key: bool| {
                let have = stored
                    .get(column)
                    .ok_or_else(|| format!("column `{column}` is missing"))?;
                let show = |ty: &str, pk| format!("{ty}{}", if pk { " PRIMARY KEY" } else { "" });
                if *have != (ty.to_string(), is_key) {
                    return Err(format!(
                        "column `{column}` is {}, but the module needs {}",
                        show(&have.0, have.1),
                        show(ty, is_key)
                    ));
                }
                Ok(())
            };
            check(KEY_COLUMN, "INTEGER", true)?;
            for c in &t.columns {
                let ty = c.codec.sql_type();
                let old = recorded.is_none() && check(c.name, "TEXT", false).is_ok();
                if old && ty == "INTEGER" && is_aliased(c.ty) {
                    out.digits.push(c.name.to_string());
                } else if old && c.codec == Codec::F64 {
                    return Err(format!(
                        "column `{}` is TEXT, but the module needs REAL. An older version of axiom made it and stored f64 values as 0, so the original values may be lost",
                        c.name
                    ));
                } else {
                    check(c.name, ty, false)?;
                }
            }
            let known = |name: &str| name == KEY_COLUMN || t.columns.iter().any(|c| c.name == name);
            if let Some(column) = stored.keys().find(|name| !known(name)) {
                return Err(format!("the module has no column `{column}`"));
            }

            // The record can be older than the table, after an ALTER TABLE. Then it is only the
            // proof that no column that is still there has another type now.
            for (column, was) in recorded
                .iter()
                .flat_map(|r| r.split(", "))
                .filter_map(|c| c.split_once(": "))
            {
                // A column can be renamed to another case of its name.
                let mut columns = t.columns.iter();
                let Some(c) = columns.find(|c| c.name.eq_ignore_ascii_case(column)) else {
                    continue;
                };
                let now = c.codec.name();
                if now == was {
                    continue;
                }
                let is_was = |old: &str| was == format!("Key<{old}>");
                let is_claimed = |(old, target): &(&str, &DurableTable)| {
                    is_was(old) && c.codec == Codec::Key(target.name.into())
                };
                if claims.iter().any(is_claimed) {
                    continue;
                }
                if let Some(old) = c.old_target.filter(|old| is_was(old)) {
                    if !self.is_durable(old)? {
                        continue;
                    }
                }
                return Err(format!(
                    "column `{column}` was stored as {was}, but the module has {now}. After its values are converted, remove the old types with `DELETE FROM {SCHEMA_TABLE} WHERE name = '{table}'`"
                ));
            }
            out.recorded = recorded.is_some_and(|r| r == declared(t));
            Ok(out)
        }

        /// Makes the table again with its columns `digits` as integers. SQLite cannot change the type
        /// of a column in place.
        fn rebuild(&self, t: &DurableTable, digits: &[String]) -> Result<(), String> {
            let old = self.read_table(t, |c, cell| {
                if digits.iter().any(|name| name == c.name) {
                    parse_digits(cell)
                } else {
                    Ok(cell)
                }
            })?;
            let mut attached = Vec::new();
            {
                // The automatic index of a constraint has no SQL.
                let mut select = self.prepare(
                    "SELECT sql FROM sqlite_master
                     WHERE tbl_name = ? COLLATE NOCASE AND type IN ('index', 'trigger') AND sql IS NOT NULL",
                )?;
                select.bind(&[Cell::Text(t.name.into())])?;
                while select.step()? {
                    attached.push(select.text(0)?);
                }
            }
            self.exec(&format!("DROP TABLE \"{}\";", t.name))?;
            self.exec(&create_table_sql(t))?;
            let mut insert = self.prepare(&insert_sql(t))?;
            for (key, row) in old.keys.iter().zip(&old.rows) {
                insert.bind(row.iter().chain([&Cell::Int(*key)]))?;
                insert.step()?;
            }
            for sql in attached {
                self.exec(&sql)?;
            }
            Ok(())
        }

        fn read(&self, tables: &[DurableTable]) -> Result<Snapshot, String> {
            let mut snapshot = Snapshot::default();
            for t in tables {
                let loaded = self.read_table(t, |_, cell| Ok(cell))?;
                snapshot.tables.insert(t.name.to_string(), loaded);
            }
            Ok(snapshot)
        }

        /// The rows of `t`, with every cell as `convert` returns it. All of them can be decoded.
        fn read_table(
            &self,
            t: &DurableTable,
            convert: impl Fn(&Column, Cell) -> Result<Cell, String>,
        ) -> Result<Loaded, String> {
            // With the name of the table, because SQLite reads an unknown "column" as a string.
            let mut cols = vec![format!("\"{}\".{KEY_COLUMN}", t.name)];
            let named = t.columns.iter();
            cols.extend(named.map(|c| format!("\"{}\".\"{}\"", t.name, c.name)));
            let mut select = self.prepare(&format!(
                "SELECT {} FROM \"{}\" ORDER BY {KEY_COLUMN} ASC",
                cols.join(", "),
                t.name
            ))?;
            let (mut keys, mut rows) = (Vec::new(), Vec::new());
            while select.step()? {
                let Cell::Int(key) = select.cell(0)? else {
                    return Err(format!("table `{}` has a key that is not a number", t.name));
                };
                let cells = (1..).zip(&t.columns).map(|(col, c)| {
                    let cell = select.cell(col).and_then(|cell| convert(c, cell));
                    cell.and_then(|cell| c.codec.decode(&cell).map(|_| cell))
                        .map_err(|e| cell_error(t.name, c, &format!("key {key}"), &e))
                });
                rows.push(cells.collect::<Result<_, String>>()?);
                keys.push(key);
            }
            Ok(Loaded::new(keys, rows))
        }

        /// Reads the durable tables into `world`. Belongs in a `transaction`, so that all tables
        /// are from one moment.
        pub(crate) fn load(
            &self,
            m: &Module,
            world: &mut VirtualWorld,
        ) -> Result<Snapshot, String> {
            let tables = durable_tables(m)?;
            let mut snapshot = self.read(&tables)?;
            for t in &tables {
                let mut rows = Vec::new();
                for cells in &snapshot.tables[t.name].rows {
                    let values = t.columns.iter().zip(cells);
                    rows.push(
                        values
                            .map(|(c, cell)| Ok((c.name.to_string(), c.codec.decode(cell)?)))
                            .collect::<Result<BTreeMap<_, _>, String>>()?,
                    );
                }
                for value in rows.iter_mut().flat_map(|row| row.values_mut()) {
                    snapshot.key_to_world(value);
                }
                world.tables.insert(t.name.to_string(), rows);
            }
            Ok(snapshot)
        }

        /// Writes the rows of `world` that are not as in `old`, and returns how many there are.
        /// Belongs in the `transaction` that read `old`.
        pub(crate) fn write_changes(
            &self,
            m: &Module,
            world: &VirtualWorld,
            old: &Snapshot,
        ) -> Result<usize, String> {
            let tables = durable_tables(m)?;
            self.write(&tables, old, &old.encode(&tables, world)?)
        }

        fn write(
            &self,
            tables: &[DurableTable],
            old: &Snapshot,
            new: &EncodedRows,
        ) -> Result<usize, String> {
            let empty = Loaded::default();
            let mut written = 0;
            for t in tables {
                let Some(rows) = new.get(t.name) else {
                    continue;
                };
                let old = old.tables.get(t.name).unwrap_or(&empty);
                if old.rows == *rows {
                    continue;
                }
                // Rows are only appended or cleared, so a position keeps its row.
                let mut update = None;
                let mut insert = None;
                for (position, row) in rows.iter().enumerate() {
                    let key = Cell::Int(old.key(position as u64)?);
                    let statement = match old.rows.get(position) {
                        Some(before) if before == row => continue,
                        Some(_) => match &mut update {
                            Some(statement) => statement,
                            none => none.insert(self.prepare(&update_sql(t))?),
                        },
                        None => match &mut insert {
                            Some(statement) => statement,
                            none => none.insert(self.prepare(&insert_sql(t))?),
                        },
                    };
                    statement.bind(row.iter().chain([&key]))?;
                    statement.step()?;
                    written += 1;
                }
                if rows.len() < old.rows.len() {
                    let mut delete = self.prepare(&format!(
                        "DELETE FROM \"{}\" WHERE {KEY_COLUMN} = ?",
                        t.name
                    ))?;
                    for key in &old.keys[rows.len()..old.rows.len()] {
                        delete.bind(&[Cell::Int(*key)])?;
                        delete.step()?;
                        written += 1;
                    }
                }
            }
            Ok(written)
        }

        /// Turns the row positions in `v`, a result of the world that this store loaded, into the
        /// keys in the database.
        pub fn keys_from_world(&self, v: &mut Value) -> Result<(), String> {
            self.loaded.borrow().keys_from_world(v)
        }

        /// Load all persisted `durable table` rows from SQLite into `VirtualWorld`.
        pub fn load_into_world(
            &self,
            m: &Module,
            world: &mut VirtualWorld,
        ) -> Result<usize, String> {
            let snapshot = self.transaction(Access::Read, || self.load(m, world))?;
            let count = snapshot.row_count();
            self.loaded.replace(snapshot);
            Ok(count)
        }

        /// Atomically write the rows that changed since `load_into_world`, and return how many
        /// there are. No transaction spans the two calls, so it is an error if the database has
        /// other rows by now. Without a load it has to be empty.
        pub fn sync_from_world(&self, m: &Module, world: &VirtualWorld) -> Result<usize, String> {
            let tables = durable_tables(m)?;
            let mut old = self.loaded.borrow_mut();
            let new = old.encode(&tables, world)?;
            if !old.differs(&new) {
                return Ok(0);
            }
            let written = self.transaction(Access::Write, || {
                let empty = Loaded::default();
                for (name, now) in &self.read(&tables)?.tables {
                    if !now.same_rows(old.tables.get(name).unwrap_or(&empty)) {
                        return Err(format!(
                            "another program changed durable table `{name}` since it was read. Nothing was stored"
                        ));
                    }
                }
                self.write(&tables, &old, &new)
            })?;
            old.replace_rows(new)?;
            Ok(written)
        }
    }

    impl Drop for SqliteStore {
        fn drop(&mut self) {
            unsafe { sqlite3_close(self.db) };
        }
    }

    /// What `check_table` found.
    #[derive(Default)]
    struct Found {
        /// Whether these declared types are on record.
        recorded: bool,
        /// The columns with integers that an older version made as TEXT.
        digits: Vec<String>,
    }

    /// Whether the column is declared by the name of another type. Before there was a
    /// `SCHEMA_TABLE`, it was made as TEXT then, whatever the type behind the name.
    fn is_aliased(ty: &TypeExpr) -> bool {
        match ty {
            TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => is_aliased(inner),
            ty => matches!(ty, TypeExpr::Named(_)),
        }
    }

    /// The parameters are the columns and then the key.
    fn insert_sql(t: &DurableTable) -> String {
        let columns = t.columns.iter().map(|c| format!("\"{}\", ", c.name));
        format!(
            "INSERT INTO \"{}\" ({}{KEY_COLUMN}) VALUES ({}?)",
            t.name,
            columns.collect::<String>(),
            "?, ".repeat(t.columns.len())
        )
    }

    /// The parameters are the columns and then the key.
    fn update_sql(t: &DurableTable) -> String {
        let columns = t.columns.iter().map(|c| format!("\"{}\" = ?", c.name));
        format!(
            "UPDATE \"{}\" SET {} WHERE {KEY_COLUMN} = ?",
            t.name,
            columns.collect::<Vec<_>>().join(", ")
        )
    }

    /// The columns with their declared types, in an order that does not depend on the source.
    fn declared(t: &DurableTable) -> String {
        let mut columns: Vec<String> = t
            .columns
            .iter()
            .map(|c| format!("{}: {}", c.name, c.codec.name()))
            .collect();
        columns.sort();
        columns.join(", ")
    }
}
