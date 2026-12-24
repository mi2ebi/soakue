#![allow(clippy::cast_precision_loss, reason = "annoying")]

mod dedup;
mod guess_metadata;
mod letters;
mod old_main;
#[cfg(test)] mod tests;
mod toadua;
mod toakao;

use std::{fs, time::Duration};

use itertools::Itertools as _;
use reqwest::blocking::Client;
use serde_json::{from_str, to_string};

use crate::dedup::dictify;

fn parse_feature_flags() -> guess_metadata::FeatureFlags {
    let args: Vec<String> = std::env::args().collect();
    let mut spec = String::new();
    let mut iter = args.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "-g" || arg == "--guess-features" {
            if let Some(val) = iter.next() {
                spec.clone_from(val);
            }
        } else if let Some(val) = arg.strip_prefix("--guess-features=") {
            spec = val.to_string();
        }
    }
    guess_metadata::FeatureFlags::parse(&spec)
}

#[allow(clippy::missing_panics_doc, reason = "github actions")]
pub fn main() {
    let flags = parse_feature_flags();
    println!("guess-metadata features: {flags:#?}");
    guess_metadata::init_features(flags);
    let client =
        Client::builder().timeout(Duration::from_mins(3)).build().expect("Building client failed");

    println!("getting stuff from toadua");
    let toadua_text = client
        .post("https://toadua.uakci.space/api")
        .body(r#"{"action": "search", "query": ["and"]}"#)
        .send()
        .expect("Couldn't receive toadua's response")
        .text()
        .expect("Couldn't convert toadua's response to a string");

    println!("getting stuff from toakao");
    let toakao_text = client
        .get("https://raw.githubusercontent.com/toaq/toakao/refs/heads/master/toakao_extended.json")
        .send()
        .expect("Couldn't receive toakao's response")
        .text()
        .expect("Couldn't convert toakao's response to a string");

    println!("jsonifying");
    let mut dict = dictify(&toadua_text);

    println!("tagging");
    let tags = toakao::tag_map(&toakao_text);
    for toa in &mut dict {
        toa.tags = tags.get(&toa.head).cloned();
    }

    let dict_str = to_string(&dict).expect("Couldn't convert dictionary data to a string");

    println!(
        "{:.02}% of entries have fancy metadata!",
        dict.iter().filter(|t| t.has_all_metadata()).count() as f64 / dict.len() as f64 * 100.
    );
    println!(
        "{:.02}% of entries have tags!",
        dict.iter().filter(|t| t.tags.is_some()).count() as f64 / dict.len() as f64 * 100.
    );

    println!("writing");
    fs::create_dir_all("data").unwrap();
    fs::write("data/toakue.json", &dict_str).unwrap();
    fs::write("data/toakue.js", format!("const dict = {dict_str};")).unwrap();

    fs::write("data/all.txt", dict.iter().map(|toa| toa.head.clone()).collect_vec().join("\n"))
        .unwrap();

    fs::write("data/readable.txt", dict.iter().map(ToString::to_string).join("\n\n")).unwrap();
    fs::write(
        "data/readable_good.txt",
        dict.iter()
            .filter(|t| !t.warn && t.score >= 0 && (!t.head.contains(' ') || t.head.contains("- ")))
            .map(ToString::to_string)
            .join("\n\n"),
    )
    .unwrap();
    let toadua = from_str::<toadua::Toadua>(&toadua_text).unwrap().results;
    fs::write(
        "data/toadua_types.txt",
        toadua
            .iter()
            .filter(|toa| toa.scope == "en")
            .filter_map(|toa| toa.typ.clone())
            .sorted()
            .dedup()
            .join("\n"),
    )
    .unwrap();

    guess_metadata::run(&dict).unwrap();
}
