//! Unsaved Data-tab edits, DBeaver-style: change freely, then Save (one transaction) or Cancel.

use std::collections::{BTreeMap, BTreeSet};

use dbrust_core::{Change, Driver, change_sql};

type Row = Vec<Option<String>>;

#[derive(Clone, Default)]
struct Snap {
    /// (row, column) -> new value, for fetched rows.
    edits: BTreeMap<(usize, usize), Option<String>>,
    deleted: BTreeSet<usize>,
    /// New rows; a None cell is unset (server DEFAULT).
    inserted: Vec<Vec<Option<Option<String>>>>,
}

#[derive(Default)]
pub struct Pending {
    cur: Snap,
    undo: Vec<Snap>,
}

/// How a cell differs from what was fetched.
#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Mark {
    Clean,
    Edited,
    Deleted,
    Inserted,
}

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.count() == 0
    }

    /// Rows that change on save.
    pub fn count(&self) -> usize {
        let s = &self.cur;
        let updated: BTreeSet<usize> = s.edits.keys().map(|k| k.0).filter(|r| !s.deleted.contains(r)).collect();
        updated.len() + s.deleted.len() + s.inserted.len()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.undo.pop() {
            self.cur = s;
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// New rows are shown after the fetched ones, as indices `rows.len()..`.
    pub fn inserted(&self) -> usize {
        self.cur.inserted.len()
    }

    /// Value shown at (r, c); the outer None is an unset cell of a new row (DEFAULT).
    pub fn get<'a>(&'a self, rows: &'a [Row], r: usize, c: usize) -> Option<Option<&'a str>> {
        match r.checked_sub(rows.len()) {
            Some(i) => self.cur.inserted.get(i)?.get(c)?.as_ref().map(|v| v.as_deref()),
            None => Some(self.cur.edits.get(&(r, c)).or(rows[r].get(c))?.as_deref()),
        }
    }

    pub fn mark(&self, rows: &[Row], r: usize, c: usize) -> Mark {
        if r >= rows.len() {
            Mark::Inserted
        } else if self.cur.deleted.contains(&r) {
            Mark::Deleted
        } else if self.cur.edits.contains_key(&(r, c)) {
            Mark::Edited
        } else {
            Mark::Clean
        }
    }

    fn checkpoint(&mut self) {
        self.undo.push(self.cur.clone());
    }

    /// Sets cells as one undo step. Rows marked for deletion are left alone.
    pub fn set(&mut self, rows: &[Row], cells: impl IntoIterator<Item = ((usize, usize), Option<String>)>) {
        self.checkpoint();
        for ((r, c), v) in cells {
            match r.checked_sub(rows.len()) {
                Some(i) => {
                    if let Some(cell) = self.cur.inserted.get_mut(i).and_then(|row| row.get_mut(c)) {
                        *cell = Some(v);
                    }
                }
                None if self.cur.deleted.contains(&r) => {}
                None if rows[r].get(c) == Some(&v) => {
                    self.cur.edits.remove(&(r, c));
                }
                None => {
                    self.cur.edits.insert((r, c), v);
                }
            }
        }
    }

    /// Appends an empty new row; returns its index.
    pub fn add(&mut self, rows: &[Row], ncols: usize) -> usize {
        self.checkpoint();
        self.cur.inserted.push(vec![None; ncols]);
        rows.len() + self.cur.inserted.len() - 1
    }

    /// Imported rows as new rows (one undo step). `values[i]` follows `columns`; unset = None.
    pub fn import(&mut self, values: Vec<Vec<Option<Option<String>>>>) {
        self.checkpoint();
        self.cur.inserted.extend(values);
    }

    /// Copies rows as new ones, leaving key columns unset (they usually must be unique).
    pub fn duplicate(&mut self, rows: &[Row], which: &BTreeSet<usize>, keys: &[usize], ncols: usize) {
        let copies: Vec<Vec<Option<Option<String>>>> = which
            .iter()
            .map(|&r| {
                (0..ncols)
                    .map(|c| self.get(rows, r, c).filter(|_| !keys.contains(&c)).map(|v| v.map(str::to_owned)))
                    .collect()
            })
            .collect();
        self.checkpoint();
        self.cur.inserted.extend(copies);
    }

    /// Marks fetched rows for deletion; new rows are just dropped.
    pub fn delete(&mut self, rows: &[Row], which: &BTreeSet<usize>) {
        self.checkpoint();
        for &r in which.iter().rev() {
            match r.checked_sub(rows.len()) {
                Some(i) if i < self.cur.inserted.len() => {
                    self.cur.inserted.remove(i);
                }
                Some(_) => {}
                None => {
                    self.cur.deleted.insert(r);
                }
            }
        }
    }

    /// UPDATE / DELETE / INSERT statements, in that order. None if the driver can't edit.
    pub fn statements(
        &self,
        driver: Driver,
        schema: &str,
        table: &str,
        columns: &[String],
        rows: &[Row],
        keys: &[usize],
    ) -> Option<Vec<String>> {
        let s = &self.cur;
        let mut by_row: BTreeMap<usize, Vec<(usize, Option<&str>)>> = BTreeMap::new();
        for (&(r, c), v) in &s.edits {
            if !s.deleted.contains(&r) {
                by_row.entry(r).or_default().push((c, v.as_deref()));
            }
        }
        by_row
            .into_iter()
            .map(|(r, set)| Change::Update(&rows[r], set))
            .chain(s.deleted.iter().map(|&r| Change::Delete(&rows[r])))
            .chain(s.inserted.iter().map(|row| {
                Change::Insert(row.iter().enumerate().filter_map(|(c, v)| Some((c, v.as_ref()?.as_deref()))).collect())
            }))
            .map(|c| change_sql(driver, schema, table, columns, keys, &c))
            .collect()
    }
}

#[test]
fn edits_undo_and_sql() {
    let cols = ["id".to_string(), "name".to_string()];
    let rows = vec![vec![Some("1".into()), Some("a".into())], vec![Some("2".into()), None]];
    let mut p = Pending::default();
    p.set(&rows, [((0, 1), Some("b".into())), ((1, 1), None)]);
    assert_eq!(p.count(), 1, "setting the fetched value back is not a change");
    let r1 = BTreeSet::from([1]);
    p.delete(&rows, &r1);
    p.duplicate(&rows, &BTreeSet::from([0]), &[0], 2);
    assert_eq!(p.get(&rows, 2, 1), Some(Some("b")));
    assert_eq!(p.get(&rows, 2, 0), None);
    let sql = p.statements(Driver::Sqlite, "main", "t", &cols, &rows, &[0]).unwrap();
    assert_eq!(
        sql,
        [
            "UPDATE \"main\".\"t\" SET \"name\" = 'b' WHERE \"id\" = '1';",
            "DELETE FROM \"main\".\"t\" WHERE \"id\" = '2';",
            "INSERT INTO \"main\".\"t\" (\"name\") VALUES ('b');",
        ]
    );
    p.undo();
    p.undo();
    assert_eq!((p.count(), p.mark(&rows, 1, 0)), (1, Mark::Clean));
    p.delete(&rows, &BTreeSet::from([2]));
    assert_eq!(p.inserted(), 0);
}
