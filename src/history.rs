//! One line per minute in a plain CSV file per day, so that it can be read without Resguard too.

use crate::vitals::{COUNT, CPU, DISK, NAMES, Values};
use std::fs::{OpenOptions, read_dir, read_to_string};
use std::io::Write;
use std::path::PathBuf;

/// The averages, and the highest processor use within the minute.
const COLUMNS: usize = COUNT + 1;
pub const CPU_PEAK: usize = COUNT;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// Seconds since 1970, start of the minute.
    pub time: i64,
    pub v: [f32; COLUMNS],
}

pub struct History {
    dir: PathBuf,
    minute: i64,
    sum: [f64; COLUMNS],
    count: u32,
}

pub fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| crate::config::home().join(".local/state"));
    base.join("resguard")
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Local calendar fields: year, month, day, hour, minute, second.
pub fn local(time: i64) -> [i32; 6] {
    let t = time as libc::time_t;
    // SAFETY: both pointers are valid for the call; tm is plain data.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec]
}

pub fn date(time: i64) -> String {
    let [y, m, d, ..] = local(time);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn clock(time: i64) -> String {
    let [.., h, m, _] = local(time);
    format!("{h:02}:{m:02}")
}

pub fn date_and_clock(time: i64) -> String {
    format!("{} {}", date(time), clock(time))
}

fn parse(text: &str, out: &mut Vec<Row>) {
    for line in text.lines() {
        let mut f = line.split(',');
        let Some(time) = f.next().and_then(|t| t.parse().ok()) else { continue };
        let _readable_time = f.next();
        let mut v = [0.0; COLUMNS];
        // A line that was cut off by a crash is left out.
        if v.iter_mut().all(|x| f.next().and_then(|t| t.parse().ok()).map(|n| *x = n).is_some()) {
            out.push(Row { time, v });
        }
    }
}

fn header() -> String {
    format!("time,local_time,{},processor_highest\n", NAMES.join(","))
}

fn line(r: &Row) -> String {
    let values: Vec<String> = r.v.iter().map(|x| if *x >= 1000.0 { format!("{x:.0}") } else { format!("{x:.1}") }).collect();
    format!("{},{},{}\n", r.time, date_and_clock(r.time), values.join(","))
}

impl History {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, minute: 0, sum: [0.0; COLUMNS], count: 0 }
    }

    /// Collects a measurement; a full minute is written. Returns true when a line was added.
    pub fn add(&mut self, time: i64, v: &Values, keep_days: u32) -> bool {
        let minute = time - time.rem_euclid(60);
        let mut written = false;
        if minute != self.minute {
            written = self.flush();
            if written && date(minute) != date(self.minute) {
                self.remove_old(time, keep_days);
            }
            self.minute = minute;
        }
        for (s, x) in self.sum.iter_mut().zip(v) {
            *s += *x as f64;
        }
        self.sum[CPU_PEAK] = self.sum[CPU_PEAK].max(v[CPU] as f64);
        self.count += 1;
        written
    }

    fn flush(&mut self) -> bool {
        if self.count == 0 {
            return false;
        }
        let n = self.count as f64;
        let v = std::array::from_fn(|i| if i == CPU_PEAK { self.sum[i] } else { self.sum[i] / n } as f32);
        let row = Row { time: self.minute, v };
        (self.sum, self.count) = ([0.0; COLUMNS], 0);
        self.write(&row).map_err(|e| eprintln!("resguard: history: {e}")).is_ok()
    }

    fn write(&self, r: &Row) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let mut f = OpenOptions::new().create(true).append(true).open(self.dir.join(format!("{}.csv", date(r.time))))?;
        let text = if f.metadata()?.len() == 0 { header() + &line(r) } else { line(r) };
        f.write_all(text.as_bytes())
    }

    /// Files named by a day, oldest first.
    fn files(&self) -> Vec<(String, PathBuf)> {
        let day = |n: &str| n.len() == 10 && n.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
        let mut v: Vec<_> = read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some((e.file_name().to_str()?.strip_suffix(".csv").filter(|n| day(n))?.to_string(), e.path())))
            .collect();
        v.sort();
        v
    }

    fn remove_old(&self, time: i64, keep_days: u32) {
        let oldest = date(time - keep_days as i64 * 86400);
        for (_, path) in self.files().into_iter().filter(|(d, _)| *d < oldest) {
            let _ = std::fs::remove_file(path);
        }
    }

    pub fn load(&self, from: i64, to: i64) -> Vec<Row> {
        let (first, last) = (date(from), date(to));
        let mut rows = vec![];
        for (_, path) in self.files().into_iter().filter(|(d, _)| (&first..=&last).contains(&d)) {
            parse(&read_to_string(path).unwrap_or_default(), &mut rows);
        }
        rows.retain(|r| (from..=to).contains(&r.time));
        rows
    }

    /// Writes everything into one file and returns how many lines it has.
    pub fn export(&self, path: &std::path::Path, json: bool) -> Result<usize, String> {
        let rows = self.load(0, now());
        let text = if json {
            let list: Vec<serde_json::Value> = rows
                .iter()
                .map(|r| {
                    let mut o = serde_json::Map::new();
                    o.insert("time".into(), r.time.into());
                    for (n, x) in NAMES.iter().copied().chain(["processor_highest"]).zip(&r.v) {
                        // Through the text, so that 12.3 does not become 12.300000190734863.
                        o.insert(n.into(), format!("{x:.1}").parse::<f64>().unwrap_or(0.0).into());
                    }
                    o.into()
                })
                .collect();
            serde_json::to_string_pretty(&list).map_err(|e| e.to_string())?
        } else {
            header() + &rows.iter().map(line).collect::<String>()
        };
        std::fs::write(path, text).map_err(|e| e.to_string())?;
        Ok(rows.len())
    }
}

/// Averages in `n` equal steps; `None` where the computer was off. The processor peak stays a peak.
pub fn steps(rows: &[Row], from: i64, to: i64, n: usize) -> Vec<Option<[f32; COLUMNS]>> {
    let mut sums = vec![([0f64; COLUMNS], 0u32); n];
    let span = (to - from).max(1) as f64;
    for r in rows.iter().filter(|r| r.time >= from && r.time < to) {
        let (s, count) = &mut sums[(((r.time - from) as f64 / span * n as f64) as usize).min(n - 1)];
        for (i, (a, x)) in s.iter_mut().zip(&r.v).enumerate() {
            *a = if i == CPU_PEAK { a.max(*x as f64) } else { *a + *x as f64 };
        }
        *count += 1;
    }
    sums.into_iter()
        .map(|(s, c)| (c > 0).then(|| std::array::from_fn(|i| if i == CPU_PEAK { s[i] } else { s[i] / c as f64 } as f32)))
        .collect()
}

/// Days until the disk is full when it keeps filling like before. Needs three days of data.
pub fn days_until_full(rows: &[Row]) -> Option<f64> {
    let (first, last) = (rows.first()?, rows.last()?);
    if last.time - first.time < 3 * 86400 {
        return None;
    }
    // Straight line through all points.
    let n = rows.len() as f64;
    let x = |r: &Row| (r.time - first.time) as f64 / 86400.0;
    let y = |r: &Row| r.v[DISK] as f64;
    let (mx, my) = (rows.iter().map(x).sum::<f64>() / n, rows.iter().map(y).sum::<f64>() / n);
    let spread: f64 = rows.iter().map(|r| (x(r) - mx).powi(2)).sum();
    let slope = rows.iter().map(|r| (x(r) - mx) * (y(r) - my)).sum::<f64>() / spread;
    (slope > 0.01).then(|| (100.0 - y(last)) / slope).filter(|d| *d < 365.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("resguard-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn writes_minutes_and_reads_them_back() {
        let dir = temp("history");
        let mut h = History::new(dir.clone());
        let t0 = 1_700_000_040;
        let mut v = [10.0; COUNT];
        assert!(!h.add(t0, &v, 30));
        v[CPU] = 30.0;
        h.add(t0 + 30, &v, 30);
        assert!(h.add(t0 + 60, &v, 30), "the first minute is complete");
        std::fs::write(dir.join("notes.csv"), "mine").unwrap();
        OpenOptions::new().append(true).open(dir.join(format!("{}.csv", date(t0)))).unwrap().write_all(b"123,cut").unwrap();
        let rows = h.load(t0 - 100, t0 + 100);
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].v[CPU], rows[0].v[CPU_PEAK], rows[0].v[DISK]), (20.0, 30.0, 10.0));
        let out = dir.join("out.json");
        assert_eq!(h.export(&out, true).unwrap(), 1);
        assert!(read_to_string(out).unwrap().contains("\"processor_highest\": 30.0"));
        h.remove_old(t0 + 40 * 86400, 30);
        assert!(h.load(0, i64::MAX / 2).is_empty(), "old days are removed");
        assert!(dir.join("notes.csv").exists(), "other files are not touched");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn steps_show_gaps() {
        let row = |time, x| Row { time, v: [x; COLUMNS] };
        let s = steps(&[row(0, 10.0), row(60, 30.0), row(540, 50.0)], 0, 600, 5);
        assert_eq!(s.iter().map(|x| x.map(|v| (v[CPU], v[CPU_PEAK]))).collect::<Vec<_>>(),
            [Some((20.0, 30.0)), None, None, None, Some((50.0, 50.0))]);
    }

    #[test]
    fn forecasts_only_with_enough_data() {
        let rows = |days: i64, per_day: f32| (0..=days).map(|d| Row { time: d * 86400, v: [50.0 + d as f32 * per_day; COLUMNS] }).collect::<Vec<_>>();
        assert_eq!(days_until_full(&rows(2, 1.0)), None);
        assert_eq!(days_until_full(&rows(10, 0.0)), None);
        assert!((days_until_full(&rows(10, 2.0)).unwrap() - 15.0).abs() < 0.01);
    }
}
