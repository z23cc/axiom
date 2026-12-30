use crate::ast::*;
#[cfg(feature = "sqlite")]
use crate::runtime::Value;
use crate::runtime::VirtualWorld;
#[cfg(feature = "sqlite")]
use std::collections::BTreeMap;
#[cfg(feature = "sqlite")]
use std::ffi::{CStr, CString};
#[cfg(feature = "sqlite")]
use std::os::raw::{c_char, c_int, c_void};
use std::path::Path;

#[cfg(feature = "sqlite")]
#[repr(C)]
struct Sqlite3 {
    _private: [u8; 0],
}

#[cfg(feature = "sqlite")]
#[repr(C)]
struct Sqlite3Stmt {
    _private: [u8; 0],
}

#[cfg(feature = "sqlite")]
const SQLITE_OK: c_int = 0;
#[cfg(feature = "sqlite")]
const SQLITE_ROW: c_int = 100;
#[cfg(feature = "sqlite")]
const SQLITE_DONE: c_int = 101;

#[cfg(feature = "sqlite")]
extern "C" {
    fn sqlite3_open(filename: *const c_char, pp_db: *mut *mut Sqlite3) -> c_int;
    fn sqlite3_close(db: *mut Sqlite3) -> c_int;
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
    fn sqlite3_step(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_finalize(stmt: *mut Sqlite3Stmt) -> c_int;
    fn sqlite3_column_int64(stmt: *mut Sqlite3Stmt, col: c_int) -> i64;
    fn sqlite3_column_text(stmt: *mut Sqlite3Stmt, col: c_int) -> *const u8;
}

#[cfg(feature = "sqlite")]
pub struct SqliteStore {
    db: *mut Sqlite3,
}

#[cfg(not(feature = "sqlite"))]
pub struct SqliteStore {
    _private: (),
}

#[cfg(not(feature = "sqlite"))]
fn sqlite_disabled() -> String {
    "SQLite persistence is disabled; rebuild axiom with `--features sqlite`".into()
}

#[cfg(not(feature = "sqlite"))]
impl SqliteStore {
    pub fn open(_path: &Path) -> Result<Self, String> {
        Err(sqlite_disabled())
    }

    pub fn exec(&self, _sql: &str) -> Result<(), String> {
        Err(sqlite_disabled())
    }

    pub fn ensure_schema(&self, _m: &Module) -> Result<String, String> {
        Err(sqlite_disabled())
    }

    pub fn load_into_world(&self, _m: &Module, _world: &mut VirtualWorld) -> Result<usize, String> {
        Err(sqlite_disabled())
    }

    pub fn sync_from_world(&self, _m: &Module, _world: &VirtualWorld) -> Result<usize, String> {
        Err(sqlite_disabled())
    }
}

#[cfg(feature = "sqlite")]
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
        if rc != SQLITE_OK || db.is_null() {
            return Err(format!("sqlite3_open failed with code {}", rc));
        }
        let store = SqliteStore { db };
        store.exec("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;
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

    /// Ensure SQLite schema exists for all `durable table` items in module.
    pub fn ensure_schema(&self, m: &Module) -> Result<String, String> {
        let ddl = generate_schema_sql(m);
        if !ddl.trim().is_empty() {
            self.exec(&ddl)?;
        }
        Ok(ddl)
    }

    /// Load all persisted `durable table` rows from SQLite into `VirtualWorld`.
    pub fn load_into_world(&self, m: &Module, world: &mut VirtualWorld) -> Result<usize, String> {
        let mut total_rows = 0usize;
        for item in &m.items {
            if let Item::Table(t) = item {
                if !t.durable {
                    continue;
                }
                let cols: Vec<String> =
                    t.fields.iter().map(|f| format!("\"{}\"", f.name)).collect();
                let sql = format!(
                    "SELECT __key, {} FROM \"{}\" ORDER BY __key ASC;",
                    cols.join(", "),
                    t.name
                );
                let csql = CString::new(sql).map_err(|e| e.to_string())?;
                let mut stmt: *mut Sqlite3Stmt = std::ptr::null_mut();
                let rc = unsafe {
                    sqlite3_prepare_v2(self.db, csql.as_ptr(), -1, &mut stmt, std::ptr::null_mut())
                };
                if rc != SQLITE_OK {
                    return Err(format!(
                        "sqlite prepare failed for {}: {}",
                        t.name,
                        self.last_err()
                    ));
                }

                let mut rows = Vec::new();
                loop {
                    let step_rc = unsafe { sqlite3_step(stmt) };
                    if step_rc == SQLITE_ROW {
                        let mut row = BTreeMap::new();
                        for (idx, f) in t.fields.iter().enumerate() {
                            let col_idx = (idx + 1) as c_int;
                            let val = read_sqlite_col(stmt, col_idx, &f.ty);
                            row.insert(f.name.clone(), val);
                        }
                        rows.push(row);
                        total_rows += 1;
                    } else if step_rc == SQLITE_DONE {
                        break;
                    } else {
                        unsafe { sqlite3_finalize(stmt) };
                        return Err(format!("sqlite step error: {}", self.last_err()));
                    }
                }
                unsafe { sqlite3_finalize(stmt) };
                world.tables.insert(t.name.clone(), rows);
            }
        }
        Ok(total_rows)
    }

    /// Atomically flush all `durable table` rows from `VirtualWorld` into SQLite in a single ACID transaction.
    pub fn sync_from_world(&self, m: &Module, world: &VirtualWorld) -> Result<usize, String> {
        let mut written = 0usize;
        let mut tx = String::new();
        for item in &m.items {
            if let Item::Table(t) = item {
                if !t.durable {
                    continue;
                }
                tx.push_str(&format!("DELETE FROM \"{}\";\n", t.name));
                if let Some(rows) = world.tables.get(&t.name) {
                    let cols: Vec<String> =
                        t.fields.iter().map(|f| format!("\"{}\"", f.name)).collect();
                    for (key_idx, row) in rows.iter().enumerate() {
                        let vals: Vec<String> = t
                            .fields
                            .iter()
                            .map(|f| {
                                let v = row.get(&f.name).cloned().unwrap_or(Value::U64(0));
                                sql_literal(&v)
                            })
                            .collect();
                        tx.push_str(&format!(
                            "INSERT INTO \"{}\" (__key, {}) VALUES ({}, {});\n",
                            t.name,
                            cols.join(", "),
                            key_idx,
                            vals.join(", ")
                        ));
                        written += 1;
                    }
                }
            }
        }
        tx.push_str("COMMIT;\n");
        self.exec("BEGIN IMMEDIATE;")?;
        if let Err(e) = self.exec(&tx) {
            let _ = self.exec("ROLLBACK;");
            return Err(e);
        }
        Ok(written)
    }
}

#[cfg(feature = "sqlite")]
impl Drop for SqliteStore {
    fn drop(&mut self) {
        if !self.db.is_null() {
            unsafe {
                sqlite3_close(self.db);
            }
        }
    }
}

pub fn generate_schema_sql(m: &Module) -> String {
    let mut out = format!(
        "-- Auto-generated by Axiom Durable Storage Compiler (module `{}`)\n",
        m.name
    );
    let mut count = 0;
    for item in &m.items {
        if let Item::Table(t) = item {
            if !t.durable {
                continue;
            }
            count += 1;
            let mut col_defs = vec!["    __key INTEGER PRIMARY KEY".to_string()];
            for f in &t.fields {
                let sql_ty = sqlite_type(&f.ty);
                let policy_comment = if f.ty.is_secret() {
                    " /* Policy: Secret - server-only */"
                } else {
                    ""
                };
                col_defs.push(format!(
                    "    \"{}\" {} NOT NULL{}",
                    f.name, sql_ty, policy_comment
                ));
            }
            out.push_str(&format!(
                "CREATE TABLE IF NOT EXISTS \"{}\" (\n{}\n);\n",
                t.name,
                col_defs.join(",\n")
            ));
        }
    }
    if count == 0 {
        String::new()
    } else {
        out
    }
}

fn sqlite_type(ty: &TypeExpr) -> &'static str {
    match ty {
        TypeExpr::U64 | TypeExpr::I64 | TypeExpr::Bool | TypeExpr::Key(_) => "INTEGER",
        TypeExpr::Str => "TEXT",
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => sqlite_type(inner),
        _ => "TEXT",
    }
}

#[cfg(feature = "sqlite")]
fn read_sqlite_col(stmt: *mut Sqlite3Stmt, col: c_int, ty: &TypeExpr) -> Value {
    match ty {
        TypeExpr::U64 => Value::U64(unsafe { sqlite3_column_int64(stmt, col) } as u64),
        TypeExpr::I64 => Value::I64(unsafe { sqlite3_column_int64(stmt, col) }),
        TypeExpr::Bool => Value::Bool(unsafe { sqlite3_column_int64(stmt, col) } != 0),
        TypeExpr::Key(tbl) => Value::Key(tbl.clone(), unsafe { sqlite3_column_int64(stmt, col) }
            as u64),
        TypeExpr::Str => {
            let p = unsafe { sqlite3_column_text(stmt, col) };
            if p.is_null() {
                Value::Str(String::new())
            } else {
                let s = unsafe {
                    CStr::from_ptr(p as *const c_char)
                        .to_string_lossy()
                        .into_owned()
                };
                Value::Str(s)
            }
        }
        TypeExpr::Secret(_, inner) | TypeExpr::Tainted(inner) => read_sqlite_col(stmt, col, inner),
        _ => Value::U64(unsafe { sqlite3_column_int64(stmt, col) } as u64),
    }
}

#[cfg(feature = "sqlite")]
fn sql_literal(v: &Value) -> String {
    match v {
        Value::U64(n) => (*n as i64).to_string(),
        Value::I64(n) => n.to_string(),
        Value::Bool(b) => if *b { "1" } else { "0" }.into(),
        Value::Key(_, id) => id.to_string(),
        Value::Str(s) => format!("'{}'", s.replace('\'', "''")),
        _ => "0".into(),
    }
}
