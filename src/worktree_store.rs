//! Worktree graphs in PostgreSQL: one schema per worktree.
//!
//! Queries name tables without a schema, so `search_path` points a whole repository at a copy.
//! `public` stays in the path for the `vector` type and the shared tables.
use crate::{
    domain::{AtlasError, Result},
    postgres::PostgresRepository,
    repository::Repository,
    worktree_graphs::WorktreeStore,
};
use md5::{Digest, Md5};

/// Tables that a copy leaves in `public`: usage statistics and the list of copies itself.
const SHARED: [&str; 2] = ["atlas_deliveries", "atlas_worktrees"];

pub struct PostgresWorktreeStore {
    database_url: String,
}

impl PostgresWorktreeStore {
    pub fn new(database_url: String) -> Self {
        Self { database_url }
    }

    fn connect(&self) -> Result<PostgresRepository> {
        let mut connection = PostgresRepository::connect(&self.database_url)?;
        // Repeated migrations and dropped schemas would fill the log with notices.
        connection.execute_static("SET client_min_messages TO warning")?;
        Ok(connection)
    }

    /// Columns, constraints and indexes of the main tables and of a copy, for comparison.
    pub fn structures(&self, id: &str) -> Result<(Vec<String>, Vec<String>)> {
        let mut connection = self.connect()?;
        let mut describe = |schema: &str| -> Result<Vec<String>> {
            // Definitions name objects outside the search path with their schema.
            connection.execute_static(&format!("SET search_path TO {schema}, public"))?;
            let lines = strings(connection.query(
                "SELECT c.relname || ' ' || a.attname || ' ' || format_type(a.atttypid, a.atttypmod) || ' ' || a.attnotnull || ' ' || coalesce(pg_get_expr(d.adbin, d.adrelid), '')
                   FROM pg_class c JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum>0 LEFT JOIN pg_attrdef d ON d.adrelid=c.oid AND d.adnum=a.attnum
                  WHERE c.relnamespace=$1::text::regnamespace AND c.relkind='r' AND NOT c.relname=ANY(string_to_array($2,','))
                 UNION ALL
                 SELECT c.relname || ' ' || k.conname || ' ' || pg_get_constraintdef(k.oid)
                   FROM pg_constraint k JOIN pg_class c ON c.oid=k.conrelid
                  WHERE k.connamespace=$1::text::regnamespace AND k.contype<>'n' AND NOT c.relname=ANY(string_to_array($2,','))
                 UNION ALL
                 SELECT indexdef FROM pg_indexes WHERE schemaname=$1::text AND NOT tablename=ANY(string_to_array($2,','))
                 ORDER BY 1",
                &[schema, &SHARED.join(",")],
            )?);
            Ok(lines
                .into_iter()
                .filter(|line| line.contains("atlas_"))
                .map(|line| line.replace(&format!("{schema}."), ""))
                .collect())
        };
        Ok((describe("public")?, describe(&schema(id))?))
    }
}

impl WorktreeStore for PostgresWorktreeStore {
    fn stored(&self) -> Result<Vec<String>> {
        Ok(strings(self.connect()?.query(
            "SELECT id FROM public.atlas_worktrees ORDER BY id",
            &[],
        )?))
    }

    fn create(&self, id: &str) -> Result<()> {
        let mut connection = self.connect()?;
        let schema = schema(id);
        // One snapshot of the main graph, also while it is being published.
        connection.execute_static("BEGIN ISOLATION LEVEL REPEATABLE READ")?;
        copy_main_graph(&mut connection, id, &schema)?;
        // An error above closes the connection, which rolls the transaction back.
        connection.execute_static("COMMIT")
    }

    fn open(&self, id: &str) -> Result<Box<dyn Repository>> {
        let schema = schema(id);
        let mut connection = self.connect()?;
        let found = connection.query(
            "SELECT 1 FROM public.atlas_worktrees WHERE id=$1 AND to_regnamespace(schema_name) IS NOT NULL",
            &[id],
        )?;
        if found.is_empty() {
            return Err(AtlasError::missing("worktree graph not found"));
        }
        connection.use_schema(&schema)?;
        // A newer Atlas opens copies made by an older one.
        connection.execute_static("BEGIN")?;
        complete_schema(&mut connection, &schema)?;
        connection.execute_static("COMMIT")?;
        Ok(Box::new(connection))
    }

    fn remove(&self, id: &str) -> Result<()> {
        let mut connection = self.connect()?;
        connection.execute_static("BEGIN")?;
        connection.execute_static(&format!("DROP SCHEMA IF EXISTS {} CASCADE", schema(id)))?;
        connection.query("DELETE FROM public.atlas_worktrees WHERE id=$1", &[id])?;
        connection.execute_static("COMMIT")
    }
}

fn copy_main_graph(connection: &mut PostgresRepository, id: &str, schema: &str) -> Result<()> {
    connection.execute_static("SET LOCAL search_path TO public")?;
    // Read from the catalog, so that a new migration needs no change here. Keys are read
    // while `public` is the path: the table a foreign key refers to is then unqualified.
    let tables = connection.query(
        "SELECT c.relname, string_agg(quote_ident(a.attname), ',' ORDER BY a.attnum)
           FROM pg_class c JOIN pg_attribute a ON a.attrelid=c.oid AND a.attnum>0 AND NOT a.attisdropped AND a.attgenerated=''
          WHERE c.relnamespace='public'::regnamespace AND c.relkind='r' AND c.relname LIKE 'atlas\\_%' AND NOT c.relname=ANY(string_to_array($1,','))
          GROUP BY c.relname ORDER BY c.relname",
        &[&SHARED.join(",")],
    )?;
    let keys = strings(connection.query(
        "SELECT format('ALTER TABLE %s.%I ADD CONSTRAINT %I %s', $1::text, c.relname, k.conname, pg_get_constraintdef(k.oid))
           FROM pg_constraint k JOIN pg_class c ON c.oid=k.conrelid
          WHERE c.relnamespace='public'::regnamespace AND c.relname LIKE 'atlas\\_%' AND k.contype IN ('p','u','f') AND NOT c.relname=ANY(string_to_array($2,','))
          ORDER BY k.contype='f', k.conname",
        &[schema, &SHARED.join(",")],
    )?);
    connection.execute_static(&format!("CREATE SCHEMA {schema}"))?;
    connection.execute_static(&format!("SET LOCAL search_path TO {schema}, public"))?;
    let mut names = Vec::new();
    for row in tables {
        let [Some(table), Some(columns)] = row.as_slice() else {
            return Err(AtlasError::storage("unexpected catalog row"));
        };
        // Publication time is the copy's own: its absence means "not ready".
        let rows = if table == "atlas_meta" {
            " WHERE key <> 'indexed_at'"
        } else {
            ""
        };
        connection.execute_static(&format!(
            "CREATE TABLE {schema}.{table} (LIKE public.{table} INCLUDING DEFAULTS INCLUDING GENERATED INCLUDING CONSTRAINTS);
             INSERT INTO {schema}.{table} ({columns}) SELECT {columns} FROM public.{table}{rows}"
        ))?;
        names.push(format!("{schema}.{table}"));
    }
    // Keys and indexes after the rows: three times faster than filling indexed tables.
    for key in keys {
        connection.execute_static(&key)?;
    }
    complete_schema(connection, schema)?;
    connection.execute_static(&format!("ANALYZE {}", names.join(", ")))?;
    connection.query(
        "INSERT INTO public.atlas_worktrees(id, schema_name) VALUES ($1,$2)",
        &[id, schema],
    )?;
    Ok(())
}

/// Adds whatever the migrations define and the schema lacks; shared tables stay in `public`.
fn complete_schema(connection: &mut PostgresRepository, schema: &str) -> Result<()> {
    connection.run_migrations()?;
    for table in SHARED {
        connection.execute_static(&format!("DROP TABLE {schema}.{table}"))?;
    }
    Ok(())
}

/// A worktree name is arbitrary text; its digest is a safe identifier.
fn schema(id: &str) -> String {
    let digest = format!("{:x}", Md5::digest(id.as_bytes()));
    format!("atlas_wt_{}", &digest[..16])
}

fn strings(rows: Vec<Vec<Option<String>>>) -> Vec<String> {
    rows.into_iter()
        .filter_map(|row| row.into_iter().next().flatten())
        .collect()
}
