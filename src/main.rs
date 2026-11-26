use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use fst::{IntoStreamer, Map, MapBuilder, Streamer};
use memmap2::Mmap;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::PathBuf;
use std::time::Instant;

/// 离线英汉词典 MVP：ECDICT -> FST + mmap blob
#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
#[command(subcommand_required = false)]
enum Cmd {
    /// 无参数时进入交互模式
    #[command(hide = true)]
    Repl {
        #[arg(short, long, default_value = "data")]
        dir: PathBuf,
    },
    /// 把 ECDICT CSV 编译成 en.fst + en.blob
    Build {
        csv: PathBuf,
        /// 输出目录
        #[arg(short, long, default_value = "data")]
        out: PathBuf,
    },
    /// 把 CC-CEDICT 编译成 zh.fst + zh.blob
    BuildZh {
        src: PathBuf,
        /// 输出目录
        #[arg(short, long, default_value = "data")]
        out: PathBuf,
    },
    /// 查词（默认精确，-p 前缀补全）
    Get {
        word: Option<String>,
        #[arg(short, long, default_value = "data")]
        dir: PathBuf,
        /// 前缀补全模式
        #[arg(short, long)]
        prefix: bool,
        /// 最多显示条数
        #[arg(short = 'n', long, default_value_t = 15)]
        limit: usize,
    },
}

#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    phonetic: String,
    translation: String,
    tag: String,
    frq: u32,
    collins: u32,
    bnc: u32,
}

/// 排序分，越小越靠前：(柯林斯星级降序, 词频名次升序)
/// frq/bnc 是排名：越小越常用，0 = 无数据 → 视为最大垫底
fn rank(e: &Entry) -> (u32, u32) {
    let f = |x: u32| if x == 0 { u32::MAX } else { x };
    (5 - e.collins.min(5), f(e.bnc).min(f(e.frq)))
}

fn unesc(s: &str) -> String {
    s.replace("\\n", "\n")
}

fn cmd_build(csv: PathBuf, out: PathBuf) -> Result<()> {
    let t = Instant::now();
    let mut rdr = csv::ReaderBuilder::new()
        .flexible(true)
        .from_path(&csv)
        .with_context(|| format!("打开 {}", csv.display()))?;
    let hdr = rdr.headers()?.clone();
    let idx = |name: &str| hdr.iter().position(|h| h == name).unwrap_or(usize::MAX);
    let (iw, ip, it, ig, ifq, ic, ib, ie) = (
        idx("word"),
        idx("phonetic"),
        idx("translation"),
        idx("tag"),
        idx("frq"),
        idx("collins"),
        idx("bnc"),
        idx("exchange"),
    );
    let get = |r: &csv::StringRecord, i: usize| -> String {
        if i == usize::MAX {
            String::new()
        } else {
            r.get(i).unwrap_or("").to_owned()
        }
    };

    let mut items: Vec<(String, Entry)> = Vec::new();
    let mut infl: Vec<(String, String)> = Vec::new();
    for rec in rdr.records() {
        let r = rec?;
        let w = get(&r, iw).trim().to_lowercase();
        if w.is_empty() {
            continue;
        }
        let e = Entry {
            phonetic: get(&r, ip),
            translation: unesc(get(&r, it).trim()),
            tag: get(&r, ig),
            frq: get(&r, ifq).parse().unwrap_or(0),
            collins: get(&r, ic).parse::<f32>().unwrap_or(0.0) as u32,
            bnc: get(&r, ib).parse().unwrap_or(0),
        };
        // exchange 反向解析：变形 -> 原型
        for part in get(&r, ie).split('/') {
            let Some((kind, forms)) = part.split_once(':') else {
                continue;
            };
            for f in forms.split(',') {
                let f = f.trim().to_lowercase();
                if f.is_empty() {
                    continue;
                }
                if kind == "0" {
                    infl.push((w.clone(), f)); // w 是变形，0 指向原型
                } else {
                    infl.push((f, w.clone())); // w 是原型，其余是变形
                }
            }
        }
        items.push((w, e));
    }
    let off = write_pairs(&out, "en", &mut items)?;

    // 词形还原索引：变形 -> 原型字符串
    infl.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    infl.dedup_by(|a, b| a.0 == b.0);
    let mut iblob = BufWriter::new(File::create(out.join("infl.blob"))?);
    let mut ibld = MapBuilder::new(BufWriter::new(File::create(out.join("infl.fst"))?))?;
    let mut ioff = 0u64;
    for (k, lemma) in &infl {
        let bytes = lemma.as_bytes();
        iblob.write_all(bytes)?;
        ibld.insert(k.as_bytes(), (ioff << 20) | bytes.len() as u64)?;
        ioff += bytes.len() as u64;
    }
    ibld.finish()?;
    iblob.flush()?;
    println!("词形索引: {} 条", infl.len());
    println!(
        "构建完成: {} 词条, blob {} KB, 耗时 {:?}",
        items.len(),
        off / 1024,
        t.elapsed()
    );
    Ok(())
}

/// 排序 + 去重 + 写出 base.fst / base.blob，返回 blob 字节数
fn write_pairs(out: &PathBuf, base: &str, items: &mut Vec<(String, Entry)>) -> Result<u64> {
    // FST 要求键严格递增：按字节排序；同键保留排序分更优的
    items.sort_by(|a, b| {
        a.0.as_bytes()
            .cmp(b.0.as_bytes())
            .then(rank(&a.1).cmp(&rank(&b.1)))
    });
    items.dedup_by(|a, b| a.0 == b.0);
    std::fs::create_dir_all(out)?;
    let mut blob = BufWriter::new(File::create(out.join(format!("{base}.blob")))?);
    let mut bld = MapBuilder::new(BufWriter::new(File::create(
        out.join(format!("{base}.fst")),
    )?))?;
    let mut off = 0u64;
    for (k, e) in items.iter() {
        let bytes = postcard::to_allocvec(e)?;
        assert!(bytes.len() < (1 << 20), "entry too big: {k}");
        blob.write_all(&bytes)?;
        bld.insert(k.as_bytes(), (off << 20) | bytes.len() as u64)?;
        off += bytes.len() as u64;
    }
    bld.finish()?;
    blob.flush()?;
    Ok(off)
}

/// CC-CEDICT 格式：繁体 简体 [pin1 yin1] /释义1/释义2/
fn cmd_build_zh(src: PathBuf, out: PathBuf) -> Result<()> {
    let t = Instant::now();
    let text = std::fs::read_to_string(&src).with_context(|| format!("打开 {}", src.display()))?;
    let mut items: Vec<(String, Entry)> = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let Some((head, rest)) = line.split_once('[') else {
            continue;
        };
        let mut hw = head.split_whitespace();
        let (Some(trad), Some(simp)) = (hw.next(), hw.next()) else {
            continue;
        };
        let Some((pinyin, defs)) = rest.split_once(']') else {
            continue;
        };
        let e = Entry {
            phonetic: pinyin.trim().to_owned(),
            translation: defs
                .trim()
                .trim_matches('/')
                .split('/')
                .collect::<Vec<_>>()
                .join("\n"),
            tag: String::new(),
            frq: 0,
            collins: 0,
            bnc: 0,
        };
        items.push((simp.to_owned(), e.clone()));
        if trad != simp {
            items.push((trad.to_owned(), e)); // 繁体也能查
        }
    }
    // 同词多行（多音字/多义）：合并拼音与释义，不丢弃
    items.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    items.dedup_by(|a, b| {
        if a.0 != b.0 {
            return false;
        }
        if !b.1.phonetic.contains(&a.1.phonetic) {
            b.1.phonetic.push_str(" | ");
            b.1.phonetic.push_str(&a.1.phonetic);
        }
        b.1.translation.push('\n');
        b.1.translation.push_str(&a.1.translation);
        true
    });
    let n = items.len();
    let off = write_pairs(&out, "zh", &mut items)?;
    println!(
        "中词典: {n} 词条, blob {} KB, 耗时 {:?}",
        off / 1024,
        t.elapsed()
    );
    Ok(())
}

struct Dict {
    fst: Map<Mmap>,
    blob: Mmap,
    infl: Option<(Map<Mmap>, Mmap)>,
}

impl Dict {
    fn open(dir: &PathBuf, base: &str) -> Result<Self> {
        let f = unsafe { Mmap::map(&File::open(dir.join(format!("{base}.fst")))?)? };
        let b = unsafe { Mmap::map(&File::open(dir.join(format!("{base}.blob")))?)? };
        let infl = if base == "en" {
            let inf = unsafe { Mmap::map(&File::open(dir.join("infl.fst"))?)? };
            let ib = unsafe { Mmap::map(&File::open(dir.join("infl.blob"))?)? };
            Some((Map::new(inf)?, ib))
        } else {
            None
        };
        Ok(Self {
            fst: Map::new(f)?,
            blob: b,
            infl,
        })
    }
    fn at(&self, v: u64) -> Option<Entry> {
        let off = (v >> 20) as usize;
        let len = (v & 0xFFFFF) as usize;
        postcard::from_bytes(self.blob.get(off..off + len)?).ok()
    }
    /// 变形查原型：infl.fst 命中后从 iblob 取出原型字符串
    fn lemma(&self, q: &str) -> Option<String> {
        let (infl, iblob) = self.infl.as_ref()?;
        let v = infl.get(q.as_bytes())?;
        let off = (v >> 20) as usize;
        let len = (v & 0xFFFFF) as usize;
        std::str::from_utf8(iblob.get(off..off + len)?)
            .ok()
            .map(str::to_owned)
    }
    fn print(word: &str, e: &Entry) {
        print!("\x1b[1;36m{word}\x1b[0m");
        if !e.phonetic.is_empty() {
            print!("  [{}]", e.phonetic);
        }
        if !e.tag.is_empty() {
            print!("  \x1b[33m{}\x1b[0m", e.tag);
        }
        println!();
        if !e.translation.is_empty() {
            for line in e.translation.lines() {
                println!("  {line}");
            }
        }
        println!();
    }
}

fn cmd_get(word: String, dir: PathBuf, prefix: bool, limit: usize) -> Result<()> {
    let t = Instant::now();
    let q = word.trim().to_lowercase();
    // 含汉字 → 中词典，否则英词典
    let is_zh = q.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    let d = Dict::open(&dir, if is_zh { "zh" } else { "en" })
        .context("打开词典失败，先运行 build / build-zh")?;
    let open_us = t.elapsed().as_micros();

    let t2 = Instant::now();
    if prefix {
        let mut s = d.fst.range().ge(q.as_bytes()).into_stream();
        let mut hits: Vec<(String, Entry)> = Vec::new();
        while let Some((k, v)) = s.next() {
            let k = std::str::from_utf8(k)?.to_owned();
            if !k.starts_with(&q) {
                break;
            }
            if let Some(e) = d.at(v) {
                hits.push((k, e));
            }
        }
        hits.sort_by_key(|(_, e)| rank(e));
        let n = hits.len();
        for (k, e) in hits.iter().take(limit) {
            Dict::print(k, e);
        }
        eprintln!(
            "({n} 命中, 显示 {}, 查询 {} µs)",
            limit.min(n),
            t2.elapsed().as_micros()
        );
    } else if let Some(e) = d.fst.get(q.as_bytes()).and_then(|v| d.at(v)) {
        Dict::print(&q, &e);
        eprintln!("(查询 {} µs)", t2.elapsed().as_micros());
    } else if let Some(l) = d.lemma(&q) {
        // 精确未命中 → 词形还原后再查
        if let Some(e) = d.fst.get(l.as_bytes()).and_then(|v| d.at(v)) {
            Dict::print(&l, &e);
            eprintln!("({q} → 原型 {l}, 查询 {} µs)", t2.elapsed().as_micros());
        } else {
            eprintln!("未收录: {q}（原型 {l} 也无释义）");
            std::process::exit(1);
        }
    } else {
        eprintln!("未收录: {q}（试试 -p 前缀搜索）");
        std::process::exit(1);
    }
    eprintln!("(mmap 打开 {open_us} µs)");
    Ok(())
}

fn cmd_repl(dir: PathBuf) -> Result<()> {
    use std::io::{BufRead, Write};
    let en = Dict::open(&dir, "en")?;
    let zh = Dict::open(&dir, "zh")?;
    println!("wordict 交互模式（中英互查）— q 退出，-p 前缀搜索");
    let stdin = std::io::stdin();
    loop {
        print!("\x1b[1;32m>\x1b[0m ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        if stdin.lock().read_line(&mut line)? == 0 {
            break; // Ctrl+D
        }
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line == "q" || line == "quit" || line == "exit" {
            break;
        }
        let (prefix, q) = match line.strip_prefix("-p ") {
            Some(rest) => (true, rest.trim()),
            None => (false, line),
        };
        let is_zh = q.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
        let d = if is_zh { &zh } else { &en };
        let t = Instant::now();
        if prefix {
            let mut s = d.fst.range().ge(q.as_bytes()).into_stream();
            let mut hits: Vec<(String, Entry)> = Vec::new();
            while let Some((k, v)) = s.next() {
                let k = std::str::from_utf8(k).unwrap_or_default().to_owned();
                if !k.starts_with(q) {
                    break;
                }
                if let Some(e) = d.at(v) {
                    hits.push((k, e));
                }
            }
            hits.sort_by_key(|(_, e)| rank(e));
            for (k, e) in hits.iter().take(15) {
                Dict::print(k, e);
            }
            println!("({} 命中, {} µs)\n", hits.len(), t.elapsed().as_micros());
        } else if let Some(e) = d.fst.get(q.as_bytes()).and_then(|v| d.at(v)) {
            Dict::print(q, &e);
            println!("({} µs)\n", t.elapsed().as_micros());
        } else if let Some(l) = d.lemma(q) {
            // 词形还原（仅英词典有 infl）
            if let Some(e) = d.fst.get(l.as_bytes()).and_then(|v| d.at(v)) {
                Dict::print(&l, &e);
                println!("({q} → 原型 {l}, {} µs)\n", t.elapsed().as_micros());
            } else {
                println!("未收录: {q}（原型 {l} 也无释义）\n");
            }
        } else {
            println!("未收录: {q}（试试 -p 前缀搜索）\n");
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    match Cli::parse().cmd {
        Cmd::Build { csv, out } => cmd_build(csv, out),
        Cmd::BuildZh { src, out } => cmd_build_zh(src, out),
        Cmd::Get {
            word,
            dir,
            prefix,
            limit,
        } => match word {
            Some(word) => cmd_get(word, dir, prefix, limit),
            None => cmd_repl(dir),
        },
        Cmd::Repl { dir } => cmd_repl(dir),
    }
}
