// Metadata guesser v3: context-free feature training plus hard-constraint joint
// decoding mostly written by gpt 5.6/6 and sonnet 5

#![expect(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "annoying"
)]

use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write as _},
    sync::{LazyLock, OnceLock},
    time::Instant,
};

use itertools::Itertools as _;
use rayon::prelude::*;
use regex::Regex;

use crate::toadua::{Toa, split_into_raku};

const VALID_PRONOUNS: &[&str] = &["hó", "máq", "hóq", "tá"];
const VALID_SUBJECTS: &[&str] = &["sA", "sI", "sE", "sP", "sS", "sF"];
const FRAME_SLOT_LETTERS: &str = "ijk";

static FEATURES: OnceLock<FeatureFlags> = OnceLock::new();

#[derive(Clone, Copy, Debug)]
#[allow(clippy::struct_excessive_bools, reason = "feature flags")]
pub struct FeatureFlags {
    pub boundary_indexed: bool,
    pub boundary_anydist: bool,
    pub boundary_bigram: bool,
    pub char_ngrams: bool,
    pub raku_last2: bool,
}

impl Default for FeatureFlags {
    // matches what's currently shipped: everything on
    fn default() -> Self {
        Self {
            boundary_indexed: true,
            boundary_anydist: true,
            boundary_bigram: true,
            char_ngrams: true,
            raku_last2: true,
        }
    }
}

impl FeatureFlags {
    pub fn parse(spec: &str) -> Self {
        let mut flags = Self::default();
        for tok in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let (name, enable) = tok.strip_prefix("no-").map_or((tok, true), |rest| (rest, false));
            match name {
                "boundary" => {
                    flags.boundary_indexed = enable;
                    flags.boundary_anydist = enable;
                    flags.boundary_bigram = enable;
                }
                "anydist" => flags.boundary_anydist = enable,
                "indexed" => flags.boundary_indexed = enable,
                "bigram" => flags.boundary_bigram = enable,
                "char-ngrams" => flags.char_ngrams = enable,
                "raku-last2" => flags.raku_last2 = enable,
                other => eprintln!("warning: unknown feature flag `{other}` in -g, ignoring"),
            }
        }
        flags
    }
}

pub fn init_features(flags: FeatureFlags) {
    FEATURES.set(flags).expect("init_features called more than once");
}

fn features() -> FeatureFlags { FEATURES.get().copied().unwrap_or_default() }

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
enum Field {
    Frame,
    Distribution,
    Pronoun,
    Subject,
}

impl Field {
    const ALL: [Self; 4] = [Self::Frame, Self::Distribution, Self::Pronoun, Self::Subject];

    const fn name(self) -> &'static str {
        match self {
            Self::Frame => "frame",
            Self::Distribution => "distribution",
            Self::Pronoun => "pronoun",
            Self::Subject => "subject",
        }
    }

    fn get(self, toa: &Toa) -> Option<&str> {
        match self {
            Self::Frame => toa.frame.as_deref(),
            Self::Distribution => toa.distribution.as_deref(),
            Self::Pronoun => toa.pronoun.as_deref(),
            Self::Subject => toa.subject.as_deref(),
        }
    }

    fn valid_value(self, value: &str) -> bool {
        match self {
            Self::Frame | Self::Distribution => !value.is_empty(),
            Self::Pronoun => VALID_PRONOUNS.contains(&value),
            Self::Subject => VALID_SUBJECTS.contains(&value),
        }
    }
}

fn tokenize(text: &str) -> Vec<String> {
    fn flush(current: &mut String, tokens: &mut Vec<String>) {
        if !current.is_empty() {
            if current.starts_with('_') {
                tokens.push(current.clone());
            } else {
                tokens.push(current.to_lowercase());
            }
            current.clear();
        }
    }

    let mut tokens = Vec::new();
    let mut current = String::new();

    for ch in text.chars() {
        if ch == '▯' {
            flush(&mut current, &mut tokens);
            tokens.push("▯".to_string());
        } else if ch.is_alphanumeric() || ch == '_' {
            current.push(ch);
        } else {
            flush(&mut current, &mut tokens);
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

fn char_ngrams(text: &str, min_n: usize, max_n: usize) -> Vec<String> {
    let chars: Vec<char> = text.to_lowercase().chars().collect();
    let mut out = Vec::new();
    for n in min_n ..= max_n {
        if n > chars.len() {
            break;
        }
        for i in 0 ..= chars.len() - n {
            let gram: String = chars[i .. i + n].iter().collect();
            out.push(format!("_C{n}_{gram}"));
        }
    }
    out
}

#[derive(Clone, Copy, Debug, Default)]
#[allow(clippy::struct_excessive_bools, reason = "")]
struct MetadataVisibility {
    frame: bool,
    distribution: bool,
    pronoun: bool,
    subject: bool,
}

impl MetadataVisibility {
    const NONE: Self = Self { frame: false, distribution: false, pronoun: false, subject: false };

    const fn shows(self, field: Field) -> bool {
        match field {
            Field::Frame => self.frame,
            Field::Distribution => self.distribution,
            Field::Pronoun => self.pronoun,
            Field::Subject => self.subject,
        }
    }
}

fn metadata_features(toa: &Toa, target: Field, visibility: MetadataVisibility) -> Vec<String> {
    let mut out = Vec::new();

    for (field, value) in [
        (Field::Frame, toa.frame.as_deref()),
        (Field::Distribution, toa.distribution.as_deref()),
        (Field::Pronoun, toa.pronoun.as_deref()),
        (Field::Subject, toa.subject.as_deref()),
    ] {
        if field != target && visibility.shows(field) {
            if let Some(value) = value {
                out.push(format!(
                    "_KNOWN_{}_{}",
                    field.name().to_uppercase(),
                    value.replace(' ', "")
                ));
            } else {
                out.push(format!("_MISSING_{}", field.name().to_uppercase()));
            }
        }
    }

    // Gloss and tags are retained as ordinary dictionary-side features. They
    // are not any of the four target metadata fields being guessed here.
    if let Some(gloss) = &toa.gloss {
        for token in tokenize(gloss) {
            out.push(format!("_GLOSS_{token}"));
        }
    }
    if let Some(tags) = &toa.tags {
        for tag in tags.split(' ').map(str::trim).filter(|x| !x.is_empty()) {
            out.push(format!("_TAG_{}", tag.to_lowercase()));
        }
    }

    out
}

fn slot_boundary_features(body: &str, slot: Option<usize>, window: usize) -> Vec<String> {
    let Some(slot) = slot else {
        return Vec::new();
    };
    let (start, end) = primary_clause_span(body);
    let clause = &body[start .. end];
    let Some((pos, _)) = clause.match_indices('▯').nth(slot) else {
        return Vec::new();
    };
    let before_tokens = tokenize(&clause[.. pos]);
    let after_tokens = tokenize(&clause[pos + '▯'.len_utf8() ..]);
    let flags = features();

    let mut out = Vec::new();
    for (i, tok) in before_tokens.iter().rev().take(window).enumerate() {
        if flags.boundary_indexed {
            out.push(format!("_BOUND_BEFORE_{}_{tok}", i + 1));
        }
        if flags.boundary_anydist {
            out.push(format!("_BOUND_BEFORE_ANYDIST_{tok}"));
        }
    }
    for (i, tok) in after_tokens.iter().take(window).enumerate() {
        if flags.boundary_indexed {
            out.push(format!("_BOUND_AFTER_{}_{tok}", i + 1));
        }
        if flags.boundary_anydist {
            out.push(format!("_BOUND_AFTER_ANYDIST_{tok}"));
        }
    }
    if flags.boundary_bigram {
        if before_tokens.len() >= 2 {
            let n = before_tokens.len();
            out.push(format!("_BOUND_BEFORE_BI_{}_{}", before_tokens[n - 2], before_tokens[n - 1]));
        }
        if after_tokens.len() >= 2 {
            out.push(format!("_BOUND_AFTER_BI_{}_{}", after_tokens[0], after_tokens[1]));
        }
    }
    out
}

fn boundary_slot(target: Field, body: &str, slot: Option<usize>) -> Option<usize> {
    match target {
        Field::Frame => Some(primary_arity(body).0.saturating_sub(1)),
        Field::Distribution => slot,
        Field::Pronoun | Field::Subject => None,
    }
}

fn extract_features(toa: &Toa, target: Field) -> Vec<String> {
    extract_features_extra_visible(toa, target, None, MetadataVisibility::NONE)
}

fn extract_features_extra(toa: &Toa, target: Field, slot: Option<usize>) -> Vec<String> {
    extract_features_extra_visible(toa, target, slot, MetadataVisibility::NONE)
}

fn extract_features_extra_visible(
    toa: &Toa,
    target: Field,
    slot: Option<usize>,
    visibility: MetadataVisibility,
) -> Vec<String> {
    let mut tokens = tokenize(&toa.body);
    let rakus = split_into_raku(&toa.head).unwrap_or_default();
    let flags = features();

    if let Some(last) = rakus.last() {
        tokens.push(format!("_RAKU_LAST_{last}"));
    }
    if let Some(first) = rakus.first() {
        tokens.push(format!("_RAKU_FIRST_{first}"));
    }
    if flags.raku_last2 && rakus.len() >= 2 {
        let a = &rakus[rakus.len() - 2];
        let b = &rakus[rakus.len() - 1];
        tokens.push(format!("_RAKU_LAST2_{a}_{b}"));
    }
    tokens.push(format!("_ARITY_{}", primary_arity(&toa.body).0));

    if toa.head.chars().next().is_some_and(char::is_uppercase) {
        tokens.push("_CAPS".to_string());
    }

    if flags.char_ngrams {
        for feature in char_ngrams(&toa.head, 2, 3) {
            tokens.push(feature);
        }
    }
    tokens.extend(metadata_features(toa, target, visibility));
    tokens.extend(slot_boundary_features(&toa.body, boundary_slot(target, &toa.body, slot), 4));

    if let (Field::Distribution, Some(slot)) = (target, slot) {
        let n = primary_arity(&toa.body).0;
        tokens.push(format!("_DIST_SLOT_{slot}_OF_{n}"));
    }

    tokens.push("_BIAS".to_string());
    tokens
}

fn token_entry_counts(dict: &[Toa], field: Field, arity: Option<usize>) -> HashMap<String, usize> {
    let mut counts = HashMap::<String, usize>::new();
    for toa in field_examples(dict, field) {
        if arity.is_some_and(|a| primary_arity(&toa.body).0 != a) {
            continue;
        }
        let feature_sets = field_feature_tokens(toa, field);
        let mut seen = HashSet::new();
        for tokens in feature_sets {
            seen.extend(tokens);
        }
        for token in seen {
            *counts.entry(token).or_insert(0) += 1;
        }
    }
    counts
}

// Return true when this period plausibly ends a sentence rather than forming
// part of an abbreviation, initial, decimal, or ellipsis. This deliberately
// errs on the side of not splitting: an accidental merge is preferable to
// treating an abbreviation as an independent definition segment.
fn period_ends_sentence(body: &str, segment_start: usize, period: usize) -> bool {
    let before = body[.. period].chars().next_back();
    let after = body[period + 1 ..].chars().next();

    // Do not split ellipses or decimal numbers.
    if before == Some('.')
        || after == Some('.')
        || (before.is_some_and(|ch| ch.is_ascii_digit())
            && after.is_some_and(|ch| ch.is_ascii_digit()))
    {
        return false;
    }

    // A full stop is a useful segment boundary when a new sentence clearly
    // starts after it. Requiring a capital letter or placeholder avoids
    // splitting abbreviations just because they contain periods.
    let rest = body[period + 1 ..].trim_start();
    let Some(next) = rest.chars().next() else {
        return true;
    };
    if !next.is_uppercase() && next != '▯' {
        return false;
    }

    let previous_word = body[segment_start .. period]
        .split_whitespace()
        .last()
        .unwrap_or("")
        .trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '.');
    let previous_lower = previous_word.to_lowercase();
    // `trim_end_matches` is important here: `previous_word` intentionally
    // retains periods so dotted initials can be recognized below.
    let abbreviation = previous_lower.trim_end_matches('.');
    if matches!(abbreviation, "e.g" | "i.e" | "etc" | "mr" | "mrs" | "ms" | "mx") {
        return false;
    }

    // Initials and dotted initialisms ("A.", "U.S.") are not sentence
    // boundaries.
    !previous_word.is_empty()
        && !previous_word.split('.').all(|part| {
            !part.is_empty() && part.chars().all(char::is_alphabetic) && part.chars().count() == 1
        })
}

fn primary_clause_span(body: &str) -> (usize, usize) {
    // Dictionary bodies often give several alternative phrasings of one
    // definition. Semicolons, question marks, and clear sentence-ending
    // periods separate those phrasings; their placeholders must not be
    // added together. The primary arity is the maximum placeholder count
    // in any one segment, never a count inferred from the metadata.
    let mut segments = Vec::new();
    let mut start = 0;

    for (index, ch) in body.char_indices() {
        let separator =
            matches!(ch, ';' | '?') || (ch == '.' && period_ends_sentence(body, start, index));
        if separator {
            segments.push((start, index));
            start = index + ch.len_utf8();
        }
    }
    segments.push((start, body.len()));

    segments
        .into_iter()
        .map(|span| {
            let arity = body[span.0 .. span.1].chars().filter(|&ch| ch == '▯').count();
            (span, arity)
        })
        .max_by_key(|(_, arity)| *arity)
        .map_or((0, 0), |(span, _)| span)
}

fn primary_arity(body: &str) -> (usize, &str) {
    let (start, end) = primary_clause_span(body);
    let clause = &body[start .. end];

    (clause.chars().filter(|&c| c == '▯').count(), clause)
}

fn primary_arity_outside_parentheses(body: &str) -> usize {
    let (_, clause) = primary_arity(body);
    let mut depth = 0_usize;
    let mut count = 0;

    for ch in clause.chars() {
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            '▯' if depth == 0 => count += 1,
            _ => {}
        }
    }

    count
}

// Every present frame/distribution annotation must have exactly the body's
// primary-clause arity. Missing annotations are ignored; they are precisely
// the fields the guesser may be asked to supply.
//
// This is a validation predicate only. It never changes an annotation.
fn arity_values_consistent(
    body_arity: usize,
    frame: Option<&str>,
    distribution: Option<&str>,
) -> bool {
    let frame_arity = frame.map(|value| value.split_whitespace().count());
    let distribution_arity = distribution.map(|value| value.split_whitespace().count());

    frame_arity.is_none_or(|arity| arity == body_arity)
        && distribution_arity.is_none_or(|arity| arity == body_arity)
        && match (frame_arity, distribution_arity) {
            (Some(frame), Some(distribution)) => frame == distribution,
            _ => true,
        }
}

fn arity_metadata_consistent(toa: &Toa) -> bool {
    arity_values_consistent(
        primary_arity(&toa.body).0,
        toa.frame.as_deref(),
        toa.distribution.as_deref(),
    )
}

fn class_weights(
    labels: impl Iterator<Item = impl AsRef<str>>,
    classes: &[String],
) -> HashMap<String, f64> {
    let mut counts = HashMap::<String, usize>::new();
    let mut n = 0;
    for label in labels {
        *counts.entry(label.as_ref().to_string()).or_insert(0) += 1;
        n += 1;
    }
    let k = classes.len().max(1) as f64;
    counts
        .into_iter()
        .map(|(class, count)| (class, (f64::from(n) / (count as f64 * k)).sqrt()))
        .collect()
}

/// Duplicate examples from under-represented classes so the model sees them
/// more often. `min_ratio` is the target count as a fraction of the
/// majority class, computed across *all* classes present in `examples`
/// (matching v1's scope — this must be called before any subset of the
/// label space is filtered out, or `max_count` stops meaning "the true
/// majority class").
fn oversample(examples: &[(Vec<String>, String)], min_ratio: f64) -> Vec<(Vec<String>, String)> {
    let mut counts = HashMap::<&str, usize>::new();
    for (_, label) in examples {
        *counts.entry(label.as_str()).or_insert(0) += 1;
    }
    let max_count = counts.values().copied().max().unwrap_or(1);
    let target = ((max_count as f64) * min_ratio).max(1.) as usize;
    let mut counts: Vec<_> = counts.into_iter().collect();
    counts.sort_by_key(|(k, _)| *k);

    let mut out = examples.to_vec();
    for (label, count) in counts {
        if count >= target {
            continue;
        }
        let mine: Vec<_> = examples.iter().filter(|(_, l)| l == label).cloned().collect();
        for i in 0 .. target - count {
            out.push(mine[i % mine.len()].clone());
        }
    }
    out
}

#[derive(Clone)]
struct LogisticRegression {
    weights: Vec<f64>,
    classes: Vec<String>,
    vocab: HashMap<String, usize>,
}

impl LogisticRegression {
    fn train<'a>(
        examples: impl Iterator<Item = (&'a [String], &'a str)>,
        weights: &HashMap<String, f64>,
        epochs: usize,
        learning_rate: f64,
    ) -> Self {
        let mut class_to_id = HashMap::new();
        let mut vocab = HashMap::new();
        let mut processed_data = Vec::new();

        for (text, label) in examples {
            let next_class_id = class_to_id.len();
            let c_id = *class_to_id.entry(label.to_string()).or_insert(next_class_id);
            let token_ids = text
                .iter()
                .map(|token| {
                    if let Some(&token_id) = vocab.get(token) {
                        token_id
                    } else {
                        let token_id = vocab.len();
                        vocab.insert(token.clone(), token_id);
                        token_id
                    }
                })
                .collect::<Vec<_>>();
            processed_data.push((token_ids, c_id));
        }

        let num_classes = class_to_id.len();
        let num_tokens = vocab.len();
        let mut classes = vec![String::new(); num_classes];
        for (name, id) in class_to_id {
            classes[id] = name;
        }

        let mut model = Self { weights: vec![0.; num_tokens * num_classes], classes, vocab };

        for epoch in 0 .. epochs {
            let lr = learning_rate / 0.05_f64.mul_add(epoch as f64, 1.);
            for (token_ids, label_id) in &processed_data {
                let mut scores = vec![0.; num_classes];
                for (c_idx, score) in scores.iter_mut().enumerate() {
                    for &t_id in token_ids {
                        *score += model.weights[t_id * num_classes + c_idx];
                    }
                }

                let max_score = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                let exps: Vec<f64> = scores.iter().map(|s| (s - max_score).exp()).collect();
                let sum_exps: f64 = exps.iter().sum();

                for (c_idx, e) in exps.iter().enumerate() {
                    let prob = e / sum_exps;
                    let target = if c_idx == *label_id { 1. } else { 0. };
                    let error = target - prob;
                    let class_weight = weights.get(&model.classes[c_idx]).copied().unwrap_or(1.);
                    for &t_id in token_ids {
                        model.weights[t_id * num_classes + c_idx] = (lr * error)
                            .mul_add(class_weight, model.weights[t_id * num_classes + c_idx]);
                    }
                }
            }
        }

        model
    }

    fn probs_from_tokens(&self, tokens: &[String]) -> Vec<f64> {
        let num_classes = self.classes.len();
        if num_classes == 0 {
            return Vec::new();
        }
        let mut scores = vec![0.; num_classes];
        for token in tokens {
            if let Some(&t_id) = self.vocab.get(token) {
                let offset = t_id * num_classes;
                for (i, score) in scores.iter_mut().enumerate() {
                    *score += self.weights[offset + i];
                }
            }
        }
        let max_score = scores.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let exps: Vec<f64> = scores.iter().map(|s| (s - max_score).exp()).collect();
        let sum_exps: f64 = exps.iter().sum();
        exps.into_iter().map(|e| e / sum_exps).collect()
    }

    fn oov_rate_tokens(&self, tokens: &[String]) -> f64 {
        if tokens.is_empty() {
            return 0.;
        }
        let oov = tokens.iter().filter(|t| !self.vocab.contains_key(t.as_str())).count();
        oov as f64 / tokens.len() as f64
    }

    fn top_tokens_per_class(&self, n: usize) -> Vec<(String, Vec<(String, f64)>)> {
        let num_classes = self.classes.len();
        let mut id_to_token = vec![String::new(); self.vocab.len()];
        for (token, &id) in &self.vocab {
            id_to_token[id].clone_from(token);
        }

        let mut classes = self.classes.clone();
        classes.sort();

        classes
            .into_iter()
            .map(|class_name| {
                let c_idx = self.classes.iter().position(|c| *c == class_name).unwrap();
                let mut weights: Vec<(String, f64)> = self
                    .vocab
                    .values()
                    .map(|&t_id| {
                        (id_to_token[t_id].clone(), self.weights[t_id * num_classes + c_idx])
                    })
                    .collect();
                weights.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(Ordering::Equal));
                weights.truncate(n);
                (class_name, weights)
            })
            .collect()
    }
}

#[derive(Default, Clone)]
struct Calibration {
    breakpoints: Vec<(f64, f64)>,
}

impl Calibration {
    fn fit(mut results: Vec<(f64, bool)>, buckets: usize) -> Self {
        if results.is_empty() {
            return Self::default();
        }
        results.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
        let buckets = buckets.max(1);
        let step = 1. / buckets as f64;
        let mut grouped: Vec<Vec<(f64, bool)>> = vec![Vec::new(); buckets];
        for pair in results {
            let idx = ((pair.0 / step).floor() as usize).min(buckets - 1);
            grouped[idx].push(pair);
        }

        // PAVA with weights, not the old pairwise midpoint approximation.
        #[derive(Clone, Copy)]
        #[allow(clippy::items_after_statements, reason = "")]
        struct Bin {
            x: f64,
            y: f64,
            n: usize,
        }
        let mut bins = Vec::new();
        for group in grouped.into_iter().filter(|g| !g.is_empty()) {
            let n = group.len();
            let x = group.iter().map(|(c, _)| *c).sum::<f64>() / n as f64;
            let y = group.iter().filter(|(_, ok)| *ok).count() as f64 / n as f64;
            bins.push(Bin { x, y, n });
        }

        let mut pooled: Vec<Bin> = Vec::new();
        for bin in bins {
            pooled.push(bin);
            while pooled.len() >= 2 {
                let b = pooled[pooled.len() - 1];
                let a = pooled[pooled.len() - 2];
                if a.y <= b.y {
                    break;
                }
                let n = a.n + b.n;
                let merged = Bin {
                    x: b.x.mul_add(b.n as f64, a.x * a.n as f64) / n as f64,
                    y: b.y.mul_add(b.n as f64, a.y * a.n as f64) / n as f64,
                    n,
                };
                pooled.pop();
                pooled.pop();
                pooled.push(merged);
            }
        }

        Self { breakpoints: pooled.into_iter().map(|b| (b.x, b.y)).collect() }
    }

    fn calibrate(&self, raw: f64) -> f64 {
        if self.breakpoints.is_empty() {
            return raw;
        }
        if raw <= self.breakpoints[0].0 {
            return self.breakpoints[0].1;
        }
        for window in self.breakpoints.windows(2) {
            assert_eq!(window.len(), 2, "universe broke {}", line!());
            let (x0, y0) = window[0];
            let (x1, y1) = window[1];
            if raw <= x1 {
                let t = {
                    let t = (raw - x0) / (x1 - x0);
                    if t.is_finite() { t } else { 1. }
                };
                return f64::mul_add(t, y1 - y0, y0);
            }
        }
        self.breakpoints.last().map_or(raw, |(_, y)| *y)
    }
}

fn base_candidate(toa: &Toa) -> bool {
    // Do not globally reject a dictionary entry because just one of its
    // frame/distribution annotations has the wrong arity. Other fields on
    // that entry may still be perfectly useful training examples.
    !toa.warn
        && toa.scope == "en"
        && !toa.head.ends_with('-')
        && (1 ..= 3).contains(&primary_arity(&toa.body).0)
}

fn annotation_value_valid(toa: &Toa, field: Field, value: &str) -> bool {
    match field {
        // Validate a frame against its own declared length here. Whether that
        // length agrees with the body's inferred arity is a separate question.
        Field::Frame => {
            let declared_arity = value.split_whitespace().count();
            valid_frame_value(value, declared_arity)
        }
        Field::Distribution | Field::Subject => field.valid_value(value),
        // The exceptional `ráı` annotation is retained as known metadata for
        // the two `raı` entries, but is deliberately not a classifier class.
        Field::Pronoun => pronoun_annotation_valid(&toa.head, value),
    }
}

fn pronoun_annotation_valid(head: &str, value: &str) -> bool {
    VALID_PRONOUNS.contains(&value) || (head == "raı" && value == "ráı")
}

fn annotation_values_valid(toa: &Toa) -> bool {
    Field::ALL
        .iter()
        .all(|&field| field.get(toa).is_none_or(|value| annotation_value_valid(toa, field, value)))
}

fn field_training_value_valid(toa: &Toa, field: Field, value: &str) -> bool {
    let body_arity = primary_arity(&toa.body).0;
    match field {
        // A frame is eligible for this model only when its own length matches
        // the body. A different malformed field on the same entry does not
        // invalidate this independently usable frame label.
        Field::Frame => valid_frame_value(value, body_arity),
        Field::Distribution => {
            field.valid_value(value) && value.split_whitespace().count() == body_arity
        }
        // `ráı` is intentionally omitted from the pronoun model: its only
        // observed entries have head `raı`, so it offers no useful general
        // prediction class for the backlog.
        Field::Pronoun => VALID_PRONOUNS.contains(&value),
        Field::Subject => field.valid_value(value),
    }
}

fn metadata_constraints_compatible(view: &KnownMetadata<'_>) -> bool {
    if matches!(view.pronoun, Some("hó" | "máq"))
        && view.subject.is_some_and(|subject| !matches!(subject, "sA" | "sI"))
    {
        return false;
    }

    if let (Some(frame), Some(distribution)) = (view.frame, view.distribution) {
        let frame_slots = frame.split_whitespace().collect::<Vec<_>>();
        let distribution_slots = distribution.split_whitespace().collect::<Vec<_>>();

        // This logical rule compares corresponding slots. If the annotation
        // lengths differ, their final slots are not safely comparable. The
        // separate arity validator rejects that structural inconsistency.
        if frame_slots.len() == distribution_slots.len() {
            let (Some(frame_last), Some(distribution_last)) =
                (frame_slots.last(), distribution_slots.last())
            else {
                return false;
            };
            if *frame_last != "c" && *distribution_last != "d" {
                return false;
            }
        }
    }

    true
}

fn metadata_constraints_compatible_toa(toa: &Toa) -> bool {
    metadata_constraints_compatible(&KnownMetadata::from_toa(toa))
}

fn field_examples(dict: &[Toa], field: Field) -> Vec<&Toa> {
    dict.iter()
        .filter(|toa| {
            base_candidate(toa)
                && metadata_constraints_compatible_toa(toa)
                && field.get(toa).is_some_and(|value| field_training_value_valid(toa, field, value))
        })
        .collect()
}

fn deterministic_hash(text: &str) -> u64 {
    // Stable FNV-1a; no random dependency needed for a reproducible experiment.
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in text.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

fn grouped_stratified_folds(examples: &[&Toa], field: Field, k: usize) -> Vec<Vec<usize>> {
    let k = k.max(2).min(examples.len().max(2));
    let mut groups: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, example) in examples.iter().enumerate() {
        groups.entry(example.head.as_str()).or_default().push(i);
    }

    let mut groups = groups.into_iter().collect::<Vec<_>>();
    groups.sort_by(|a, b| {
        let sa = deterministic_hash(a.0);
        let sb = deterministic_hash(b.0);
        sb.cmp(&sa)
    });

    let mut folds = vec![Vec::new(); k];
    let mut fold_class_counts: Vec<HashMap<String, usize>> = vec![HashMap::new(); k];
    let mut fold_sizes = vec![0; k];

    for (_, indices) in groups {
        let mut group_counts = HashMap::<String, usize>::new();
        for &i in &indices {
            if let Some(label) = field.get(examples[i]) {
                *group_counts.entry(label.to_string()).or_insert(0) += 1;
            }
        }

        let mut best_fold = 0;
        let mut best_score = f64::INFINITY;
        for fold in 0 .. k {
            let mut score = fold_sizes[fold] as f64;
            for (label, count) in &group_counts {
                let current = *fold_class_counts[fold].get(label).unwrap_or(&0) as f64;
                score = current.mul_add(1. + *count as f64, score);
            }
            if score < best_score {
                best_score = score;
                best_fold = fold;
            }
        }

        for &i in &indices {
            folds[best_fold].push(i);
        }
        fold_sizes[best_fold] += indices.len();
        for (label, count) in group_counts {
            *fold_class_counts[best_fold].entry(label).or_insert(0) += count;
        }
    }

    folds
}

fn frame_last_slot(value: &str) -> Option<&str> { value.split_whitespace().last() }

fn valid_frame_value(value: &str, n: usize) -> bool {
    let slots = value.split_whitespace().collect::<Vec<_>>();

    if slots.len() != n || n == 0 {
        return false;
    }

    slots[.. n - 1].iter().all(|&slot| slot == "c") && valid_frame_last_slot(slots[n - 1], n)
}

fn valid_frame_last_slot(label: &str, n: usize) -> bool {
    if n == 0 {
        return false;
    }

    // The label `c` is accepted as-is.
    if label == "c" {
        return true;
    }

    if n.saturating_sub(1) > FRAME_SLOT_LETTERS.chars().count() {
        return false;
    }

    let digit_count = label.chars().take_while(char::is_ascii_digit).count();
    if digit_count == 0 {
        return false;
    }

    let Some((number, suffix)) = label.get(.. digit_count).zip(label.get(digit_count ..)) else {
        return false;
    };
    let Ok(k) = number.parse::<usize>() else {
        return false;
    };

    if suffix.chars().count() != k {
        return false;
    }

    let allowed_letters = FRAME_SLOT_LETTERS
        .chars()
        .take(n.saturating_sub(1))
        .chain(std::iter::once('x'))
        .collect::<HashSet<_>>();

    suffix.chars().all(|ch| allowed_letters.contains(&ch))
}

static RE_THE_CASE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S+\s+){0,4}the case\b").unwrap());
static RE_IS_TRUE_FALSE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(is true|is false)\b").unwrap());
static RE_THAT_WHETHER_IF: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(that|whether|if)\s*$").unwrap());
static RE_PROPERTY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(property|satisf\w+|to do|doing)\s*$").unwrap());
static RE_MAKING_IT_THEM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("making (it|them)").unwrap());
static RE_RELATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\brelation\w*\s*$").unwrap());
static RE_HAPPENS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(\S+\s+){0,2}happen(s|ing)?\b").unwrap());
static RE_AFFAIRS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\baffairs\s*$").unwrap());

fn field_training_examples(train: &[&Toa], field: Field) -> Vec<(Vec<String>, String)> {
    let mut examples = Vec::new();

    for toa in train {
        let Some(value) = field.get(toa) else {
            continue;
        };

        match field {
            Field::Frame => {
                let Some(label) = frame_last_slot(value) else {
                    continue;
                };

                examples.push((extract_features(toa, field), label.to_string()));
            }

            Field::Distribution => {
                for (slot, label) in value.split_whitespace().enumerate() {
                    examples
                        .push((extract_features_extra(toa, field, Some(slot)), label.to_string()));
                }
            }

            Field::Pronoun | Field::Subject => {
                examples.push((extract_features(toa, field), value.to_string()));
            }
        }
    }

    examples
}

const EPOCHS: usize = 150;
fn train_field_models(train: &[&Toa], field: Field) -> LogisticRegression {
    let examples = field_training_examples(train, field);
    let examples =
        if matches!(field, Field::Subject) { oversample(&examples, 0.2) } else { examples };
    let classes = examples
        .iter()
        .map(|(_, label)| label.clone())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let weights = class_weights(examples.iter().map(|(_, label)| label.as_str()), &classes);
    let lr = 0.05;
    LogisticRegression::train(
        examples.iter().map(|(features, label)| (features.as_slice(), label.as_str())),
        &weights,
        EPOCHS,
        lr,
    )
}

fn field_feature_tokens(toa: &Toa, field: Field) -> Vec<Vec<String>> {
    match field {
        Field::Distribution => {
            let n = primary_arity(&toa.body).0;
            (0 .. n).map(|slot| extract_features_extra(toa, field, Some(slot))).collect()
        }
        _ => vec![extract_features(toa, field)],
    }
}

fn field_oov_rate(feature_sets: &[Vec<String>], model: &LogisticRegression) -> f64 {
    if feature_sets.is_empty() {
        return 0.;
    }

    feature_sets.iter().map(|tokens| model.oov_rate_tokens(tokens)).sum::<f64>()
        / feature_sets.len() as f64
}

fn guess_frame_heuristic(body: &str, n: usize) -> String {
    if n == 0 {
        return String::new();
    }
    let mut frame = vec!["c"; n];
    let (_, clause) = primary_arity(body);
    let last_pos = clause.rfind('▯').unwrap_or(0);
    let before = &clause[.. last_pos];
    let after = &clause[last_pos + '▯'.len_utf8() ..].trim_start();
    let lower = clause.to_lowercase();

    let last = if RE_THE_CASE.is_match(after)
        || RE_IS_TRUE_FALSE.is_match(after)
        || RE_HAPPENS.is_match(after)
        || RE_THAT_WHETHER_IF.is_match(before)
        || RE_AFFAIRS.is_match(before)
    {
        "0"
    } else if RE_PROPERTY.is_match(before) {
        match n.cmp(&2) {
            Ordering::Greater => {
                let is_manip = RE_MAKING_IT_THEM.is_match(&lower)
                    || lower.contains("gets")
                    || lower.contains("into")
                    || lower.contains("to do");
                if is_manip { "1j" } else { "1i" }
            }
            Ordering::Equal => "1i",
            Ordering::Less => "1x",
        }
    } else if RE_RELATION.is_match(before) {
        match n.cmp(&2) {
            Ordering::Greater => "2ij",
            Ordering::Equal => "2ix",
            Ordering::Less => "2xx",
        }
    } else {
        "c"
    };
    frame[n - 1] = last;
    frame.join(" ")
}

fn guess_distribution_heuristic(entry: &Toa, n: usize) -> String {
    let b = entry.body.to_lowercase();
    let n_collective = if b.starts_with("▯ and ▯") {
        2
    } else {
        usize::from(
            b.contains("each other")
                || b.contains("mutual")
                || b.contains("collectively")
                || b.contains("reciprocal")
                || b.contains("both sides")
                || entry.head.ends_with("gua"),
        )
    };
    (0 .. n).map(|i| if i < n_collective { "n" } else { "d" }).collect::<Vec<_>>().join(" ")
}

#[derive(Clone, Copy, Debug, Default)]
struct KnownMetadata<'a> {
    frame: Option<&'a str>,
    distribution: Option<&'a str>,
    pronoun: Option<&'a str>,
    subject: Option<&'a str>,
}

impl<'a> KnownMetadata<'a> {
    fn from_toa(toa: &'a Toa) -> Self {
        Self {
            frame: toa.frame.as_deref(),
            distribution: toa.distribution.as_deref(),
            pronoun: toa.pronoun.as_deref(),
            subject: toa.subject.as_deref(),
        }
    }
}

#[derive(Clone, Debug, Default)]
struct ClassScores {
    classes: Vec<String>,
    probs: Vec<f64>,
}

impl ClassScores {
    fn from_model<F>(model: &LogisticRegression, tokens: &[String], allowed: F) -> Self
    where F: Fn(&str) -> bool {
        let raw = model.probs_from_tokens(tokens);
        let mut mass = 0.;
        for (class, &probability) in model.classes.iter().zip(&raw) {
            if allowed(class.as_str()) {
                mass += probability;
            }
        }

        if mass <= 0. || !mass.is_finite() {
            return Self::default();
        }

        let mut classes = Vec::new();
        let mut probs = Vec::new();
        for (class, probability) in model.classes.iter().zip(raw) {
            if allowed(class.as_str()) {
                classes.push(class.clone());
                probs.push(probability / mass);
            }
        }
        Self { classes, probs }
    }

    fn all(model: &LogisticRegression, tokens: &[String]) -> Self {
        Self::from_model(model, tokens, |_| true)
    }

    fn probability(&self, label: &str) -> f64 {
        self.classes
            .iter()
            .position(|class| class == label)
            .and_then(|index| self.probs.get(index).copied())
            .unwrap_or(0.)
    }

    fn best(&self) -> Option<(String, f64)> {
        let mut best: Option<(usize, f64)> = None;
        for (index, &probability) in self.probs.iter().enumerate() {
            if best.is_none_or(|(_, current)| probability > current) {
                best = Some((index, probability));
            }
        }
        best.map(|(index, probability)| (self.classes[index].clone(), probability))
    }

    fn best_allowed<F>(&self, allowed: F) -> Option<(String, f64)>
    where F: Fn(&str) -> bool {
        let mut mass = 0.;
        for (class, &probability) in self.classes.iter().zip(&self.probs) {
            if allowed(class.as_str()) {
                mass += probability;
            }
        }
        if mass <= 0. || !mass.is_finite() {
            return None;
        }

        let mut best: Option<(usize, f64)> = None;
        for (index, (class, &probability)) in self.classes.iter().zip(&self.probs).enumerate() {
            if allowed(class.as_str()) {
                let conditional = probability / mass;
                if best.is_none_or(|(_, current)| conditional > current) {
                    best = Some((index, conditional));
                }
            }
        }
        best.map(|(index, probability)| (self.classes[index].clone(), probability))
    }
}

#[derive(Clone, Debug)]
struct EntryScores {
    frame: ClassScores,
    distribution: Vec<ClassScores>,
    pronoun: ClassScores,
    subject: ClassScores,
}

#[derive(Clone, Debug)]
struct Guess {
    value: String,
    confidence: f64,
}

impl Guess {
    fn fixed(value: &str) -> Self { Self { value: value.to_string(), confidence: 1. } }
}

#[derive(Clone, Debug)]
struct DecodedMetadata {
    frame: Guess,
    distribution: Guess,
    pronoun: Guess,
    subject: Guess,
}

impl DecodedMetadata {
    const fn get(&self, field: Field) -> &Guess {
        match field {
            Field::Frame => &self.frame,
            Field::Distribution => &self.distribution,
            Field::Pronoun => &self.pronoun,
            Field::Subject => &self.subject,
        }
    }
}

fn score_entry(toa: &Toa, models: &HashMap<FieldKey, LogisticRegression>) -> EntryScores {
    // `extract_features*` always uses MetadataVisibility::NONE in v3. Existing
    // target labels are never feature inputs, even when some are present.
    let frame_model = model_for_toa(models, toa, Field::Frame);
    let frame_tokens = extract_features(toa, Field::Frame);
    let n = primary_arity(&toa.body).0;
    let frame = ClassScores::from_model(frame_model, &frame_tokens, |label| {
        valid_frame_last_slot(label, n)
    });

    let distribution_model = model_for_toa(models, toa, Field::Distribution);
    let distribution = (0 .. n)
        .map(|slot| {
            let tokens = extract_features_extra(toa, Field::Distribution, Some(slot));
            ClassScores::all(distribution_model, &tokens)
        })
        .collect();

    let pronoun_model = model_for_toa(models, toa, Field::Pronoun);
    let pronoun_tokens = extract_features(toa, Field::Pronoun);
    let pronoun = ClassScores::all(pronoun_model, &pronoun_tokens);

    let subject_model = model_for_toa(models, toa, Field::Subject);
    let subject_tokens = extract_features(toa, Field::Subject);
    let subject = ClassScores::all(subject_model, &subject_tokens);

    EntryScores { frame, distribution, pronoun, subject }
}

fn raw_decode(scores: &EntryScores, n: usize) -> Result<DecodedMetadata, String> {
    let (frame_last, frame_confidence) =
        scores.frame.best().ok_or_else(|| "frame model has no valid candidates".to_string())?;
    let mut frame_slots = vec!["c".to_string(); n.saturating_sub(1)];
    frame_slots.push(frame_last);

    let mut distribution_slots = Vec::with_capacity(n);
    let mut distribution_confidence = 1.;
    for slot_scores in scores.distribution.iter().take(n) {
        let (label, confidence) =
            slot_scores.best().ok_or_else(|| "distribution model has no candidates".to_string())?;
        distribution_slots.push(label);
        distribution_confidence *= confidence;
    }

    let (pronoun, pronoun_confidence) =
        scores.pronoun.best().ok_or_else(|| "pronoun model has no candidates".to_string())?;
    let (subject, subject_confidence) =
        scores.subject.best().ok_or_else(|| "subject model has no candidates".to_string())?;

    Ok(DecodedMetadata {
        frame: Guess { value: frame_slots.join(" "), confidence: frame_confidence },
        distribution: Guess {
            value: distribution_slots.join(" "),
            confidence: distribution_confidence,
        },
        pronoun: Guess { value: pronoun, confidence: pronoun_confidence },
        subject: Guess { value: subject, confidence: subject_confidence },
    })
}

fn pronoun_subject_compatible(pronoun: &str, subject: &str) -> bool {
    !matches!(pronoun, "hó" | "máq") || matches!(subject, "sA" | "sI")
}

// This is MAP decoding under a factorized product of the two marginal
// classifiers, restricted to compatible pairs. It is not a jointly trained
// probability model; the resulting marginals are calibrated from OOF output.
fn best_compatible_pair<F>(
    left: &ClassScores,
    right: &ClassScores,
    compatible: F,
) -> Option<(String, String, f64, f64)>
where
    F: Fn(&str, &str) -> bool,
{
    let mut total_mass = 0.;
    let mut best: Option<(usize, usize, f64)> = None;

    for (left_index, left_label) in left.classes.iter().enumerate() {
        for (right_index, right_label) in right.classes.iter().enumerate() {
            if !compatible(left_label.as_str(), right_label.as_str()) {
                continue;
            }
            let mass = left.probs[left_index] * right.probs[right_index];
            total_mass += mass;
            if best.is_none_or(|(_, _, current)| mass > current) {
                best = Some((left_index, right_index, mass));
            }
        }
    }

    let (best_left, best_right, _) = best?;
    if total_mass <= 0. || !total_mass.is_finite() {
        return None;
    }

    let selected_left = &left.classes[best_left];
    let selected_right = &right.classes[best_right];
    let left_marginal = left.probability(selected_left.as_str())
        * right
            .classes
            .iter()
            .zip(&right.probs)
            .filter(|(other, _)| compatible(selected_left.as_str(), other.as_str()))
            .map(|(_, probability)| probability)
            .sum::<f64>()
        / total_mass;
    let right_marginal = right.probability(selected_right.as_str())
        * left
            .classes
            .iter()
            .zip(&left.probs)
            .filter(|(other, _)| compatible(other.as_str(), selected_right.as_str()))
            .map(|(_, probability)| probability)
            .sum::<f64>()
        / total_mass;

    Some((selected_left.clone(), selected_right.clone(), left_marginal, right_marginal))
}

fn build_distribution_guess(
    slot_scores: &[ClassScores],
    last_label: &str,
    last_confidence: f64,
) -> Result<Guess, String> {
    if slot_scores.is_empty() {
        return Err("distribution has no slots".to_string());
    }

    let mut labels = Vec::with_capacity(slot_scores.len());
    let mut confidence = 1.;
    for scores in &slot_scores[.. slot_scores.len() - 1] {
        let (label, probability) = scores
            .best()
            .ok_or_else(|| "distribution model has no candidates for a slot".to_string())?;
        labels.push(label);
        confidence *= probability;
    }
    labels.push(last_label.to_string());
    confidence *= last_confidence;

    Ok(Guess { value: labels.join(" "), confidence })
}

fn decode_frame_distribution(
    scores: &EntryScores,
    known_frame: Option<&str>,
    known_distribution: Option<&str>,
    n: usize,
) -> Result<(Guess, Guess), String> {
    if n == 0 || scores.distribution.len() != n {
        return Err("frame/distribution arity does not match the body".to_string());
    }

    // Known annotations must line up with the body before they can constrain
    // a prediction. In particular, do not silently accept a malformed known
    // frame/distribution pair just because their final slots cannot be
    // aligned.
    if known_frame.is_some_and(|frame| frame.split_whitespace().count() != n)
        || known_distribution
            .is_some_and(|distribution| distribution.split_whitespace().count() != n)
    {
        return Err("known frame/distribution arity does not match the body".to_string());
    }

    match (known_frame, known_distribution) {
        (Some(frame), Some(distribution)) => {
            let frame_slots = frame.split_whitespace().collect::<Vec<_>>();
            let distribution_slots = distribution.split_whitespace().collect::<Vec<_>>();

            let (Some(frame_last), Some(distribution_last)) =
                (frame_slots.last(), distribution_slots.last())
            else {
                return Err("known frame/distribution values have no final slot".to_string());
            };
            if *frame_last != "c" && *distribution_last != "d" {
                return Err("known frame/distribution values violate the v3 constraint".to_string());
            }

            Ok((Guess::fixed(frame), Guess::fixed(distribution)))
        }
        (Some(frame), None) => {
            let frame_last = frame_last_slot(frame)
                .ok_or_else(|| "known frame has no final slot".to_string())?;
            let allowed = |label: &str| frame_last == "c" || label == "d";
            let (last, confidence) =
                scores.distribution[n - 1].best_allowed(allowed).ok_or_else(|| {
                    "no distribution candidate is compatible with known frame".to_string()
                })?;
            let distribution = build_distribution_guess(&scores.distribution, &last, confidence)?;
            Ok((Guess::fixed(frame), distribution))
        }
        (None, Some(distribution)) => {
            let distribution_last = distribution
                .split_whitespace()
                .last()
                .ok_or_else(|| "known distribution has no final slot".to_string())?;
            // Contraposition of the stated rule: when the final distribution
            // value is not d, the corresponding final frame value must be c.
            let allowed = |label: &str| distribution_last == "d" || label == "c";
            let (last, confidence) = scores.frame.best_allowed(allowed).ok_or_else(|| {
                "no frame candidate is compatible with known distribution".to_string()
            })?;
            let mut slots = vec!["c".to_string(); n.saturating_sub(1)];
            slots.push(last);
            Ok((Guess { value: slots.join(" "), confidence }, Guess::fixed(distribution)))
        }
        (None, None) => {
            let (frame_last, distribution_last, frame_conf, distribution_conf) =
                best_compatible_pair(
                    &scores.frame,
                    &scores.distribution[n - 1],
                    |frame, distribution| frame == "c" || distribution == "d",
                )
                .ok_or_else(|| "no compatible frame/distribution candidate pair".to_string())?;
            let mut frame_slots = vec!["c".to_string(); n.saturating_sub(1)];
            frame_slots.push(frame_last);
            let frame = Guess { value: frame_slots.join(" "), confidence: frame_conf };
            let distribution = build_distribution_guess(
                &scores.distribution,
                &distribution_last,
                distribution_conf,
            )?;
            Ok((frame, distribution))
        }
    }
}

fn decode_pronoun_subject(
    scores: &EntryScores,
    known_pronoun: Option<&str>,
    known_subject: Option<&str>,
) -> Result<(Guess, Guess), String> {
    match (known_pronoun, known_subject) {
        (Some(pronoun), Some(subject)) => {
            if !pronoun_subject_compatible(pronoun, subject) {
                return Err("known pronoun/subject values violate the v3 constraint".to_string());
            }
            Ok((Guess::fixed(pronoun), Guess::fixed(subject)))
        }
        (Some(pronoun), None) => {
            let (subject, confidence) = scores
                .subject
                .best_allowed(|subject| pronoun_subject_compatible(pronoun, subject))
                .ok_or_else(|| {
                    "no subject candidate is compatible with known pronoun".to_string()
                })?;
            Ok((Guess::fixed(pronoun), Guess { value: subject, confidence }))
        }
        (None, Some(subject)) => {
            let (pronoun, confidence) = scores
                .pronoun
                .best_allowed(|pronoun| pronoun_subject_compatible(pronoun, subject))
                .ok_or_else(|| {
                    "no pronoun candidate is compatible with known subject".to_string()
                })?;
            Ok((Guess { value: pronoun, confidence }, Guess::fixed(subject)))
        }
        (None, None) => {
            let (pronoun, subject, pronoun_conf, subject_conf) =
                best_compatible_pair(&scores.pronoun, &scores.subject, pronoun_subject_compatible)
                    .ok_or_else(|| "no compatible pronoun/subject candidate pair".to_string())?;
            Ok((Guess { value: pronoun, confidence: pronoun_conf }, Guess {
                value: subject,
                confidence: subject_conf,
            }))
        }
    }
}

fn constrained_decode(
    scores: &EntryScores,
    known: KnownMetadata<'_>,
    n: usize,
) -> Result<DecodedMetadata, String> {
    if !metadata_constraints_compatible(&known) {
        return Err("known metadata already violates a v3 constraint".to_string());
    }

    let (frame, distribution) =
        decode_frame_distribution(scores, known.frame, known.distribution, n)?;
    let (pronoun, subject) = decode_pronoun_subject(scores, known.pronoun, known.subject)?;

    Ok(DecodedMetadata { frame, distribution, pronoun, subject })
}

#[derive(Default, Clone)]
struct FieldReport {
    correct: usize,
    raw_correct: usize,
    total: usize,
    calibration_data: Vec<(f64, bool)>,
    per_class: HashMap<String, (usize, usize)>,
    confusions: HashMap<(String, String), usize>,
    slot_correct: usize,
    slot_total: usize,
    per_slot: HashMap<usize, (usize, usize)>,
    per_arity: HashMap<usize, (usize, usize)>,
    changed: usize,
    corrected: usize,
    worsened: usize,
}

impl FieldReport {
    fn merge(mut self, other: Self) -> Self {
        self.correct += other.correct;
        self.raw_correct += other.raw_correct;
        self.total += other.total;
        self.calibration_data.extend(other.calibration_data);
        for (key, value) in other.per_class {
            let entry = self.per_class.entry(key).or_default();
            entry.0 += value.0;
            entry.1 += value.1;
        }
        for (key, count) in other.confusions {
            *self.confusions.entry(key).or_insert(0) += count;
        }
        self.slot_correct += other.slot_correct;
        self.slot_total += other.slot_total;
        for (key, value) in other.per_slot {
            let entry = self.per_slot.entry(key).or_default();
            entry.0 += value.0;
            entry.1 += value.1;
        }
        for (key, value) in other.per_arity {
            let entry = self.per_arity.entry(key).or_default();
            entry.0 += value.0;
            entry.1 += value.1;
        }
        self.changed += other.changed;
        self.corrected += other.corrected;
        self.worsened += other.worsened;
        self
    }
}

#[derive(Default)]
struct CvReport {
    fields: HashMap<Field, FieldReport>,
    joint_correct: usize,
    raw_joint_correct: usize,
    joint_total: usize,
    decode_failures: usize,
}

fn fit_models(train: &[&Toa]) -> HashMap<FieldKey, LogisticRegression> {
    let mut models = HashMap::new();
    for field in Field::ALL {
        let examples = field_examples_from_refs(train, field);
        let global_key = FieldKey { field, arity: None };
        models.insert(global_key, train_field_models(&examples, field));

        if matches!(field, Field::Frame) {
            let arities =
                examples.iter().map(|toa| primary_arity(&toa.body).0).collect::<HashSet<_>>();
            for arity in arities {
                let arity_examples = examples
                    .iter()
                    .copied()
                    .filter(|toa| primary_arity(&toa.body).0 == arity)
                    .collect::<Vec<_>>();
                if !arity_examples.is_empty() {
                    models.insert(
                        FieldKey { field, arity: Some(arity) },
                        train_field_models(&arity_examples, field),
                    );
                }
            }
        }
    }
    models
}

fn field_examples_from_refs<'a>(train: &[&'a Toa], field: Field) -> Vec<&'a Toa> {
    train
        .iter()
        .copied()
        .filter(|toa| {
            field.get(toa).is_some_and(|value| field_training_value_valid(toa, field, value))
        })
        .collect()
}

fn grouped_joint_cv(complete: &[&Toa], eligible: &[&Toa], k: usize) -> CvReport {
    let folds = grouped_stratified_folds(complete, Field::Frame, k);

    folds
        .into_par_iter()
        .filter(|indices| !indices.is_empty())
        .map(|test_indices| {
            let mut report = CvReport::default();
            let test_heads: HashSet<&str> =
                test_indices.iter().map(|&i| complete[i].head.as_str()).collect();
            let train = eligible
                .iter()
                .copied()
                .filter(|toa| !test_heads.contains(toa.head.as_str()))
                .collect::<Vec<_>>();
            if train.is_empty() {
                return report;
            }

            let models = fit_models(&train);
            for &index in &test_indices {
                let toa = complete[index];
                let n = primary_arity(&toa.body).0;
                let scores = score_entry(toa, &models);
                let Ok(raw) = raw_decode(&scores, n) else {
                    report.decode_failures += 1;
                    continue;
                };
                // Critical: CV hides every one of the four metadata labels.
                // The test entry's actual values are used only after decoding.
                let Ok(constrained) = constrained_decode(&scores, KnownMetadata::default(), n)
                else {
                    report.decode_failures += 1;
                    continue;
                };

                let mut all_correct = true;
                let mut raw_all_correct = true;
                for field in Field::ALL {
                    let actual = field.get(toa).expect("complete CV example");
                    let raw_guess = raw.get(field);
                    let guess = constrained.get(field);
                    let raw_correct = metadata_value_equal(field, &raw_guess.value, actual);
                    let correct = metadata_value_equal(field, &guess.value, actual);
                    all_correct &= correct;
                    raw_all_correct &= raw_correct;

                    let entry = report.fields.entry(field).or_default();
                    entry.total += 1;
                    entry.raw_correct += usize::from(raw_correct);
                    entry.correct += usize::from(correct);
                    entry.calibration_data.push((guess.confidence, correct));
                    if raw_guess.value != guess.value {
                        entry.changed += 1;
                        if correct && !raw_correct {
                            entry.corrected += 1;
                        } else if raw_correct && !correct {
                            entry.worsened += 1;
                        }
                    }

                    let class = entry.per_class.entry(actual.to_string()).or_default();
                    class.0 += usize::from(correct);
                    class.1 += 1;
                    *entry
                        .confusions
                        .entry((actual.to_string(), guess.value.clone()))
                        .or_insert(0) += 1;

                    if matches!(field, Field::Frame) {
                        let arity = n;
                        let arity_entry = entry.per_arity.entry(arity).or_default();
                        arity_entry.0 += usize::from(correct);
                        arity_entry.1 += 1;
                    }

                    if matches!(field, Field::Distribution) {
                        let actual_slots = actual.split_whitespace().collect::<Vec<_>>();
                        let predicted_slots = guess.value.split_whitespace().collect::<Vec<_>>();
                        for slot in 0 .. actual_slots.len().max(predicted_slots.len()) {
                            let slot_correct = actual_slots.get(slot) == predicted_slots.get(slot);
                            entry.slot_correct += usize::from(slot_correct);
                            entry.slot_total += 1;
                            let slot_entry = entry.per_slot.entry(slot).or_default();
                            slot_entry.0 += usize::from(slot_correct);
                            slot_entry.1 += 1;
                        }
                    }
                }
                report.joint_total += 1;
                report.joint_correct += usize::from(all_correct);
                report.raw_joint_correct += usize::from(raw_all_correct);
            }
            report
        })
        .reduce(CvReport::default, |mut a, b| {
            a.joint_correct += b.joint_correct;
            a.raw_joint_correct += b.raw_joint_correct;
            a.joint_total += b.joint_total;
            a.decode_failures += b.decode_failures;
            for (field, report) in b.fields {
                let merged = a.fields.remove(&field).unwrap_or_default().merge(report);
                a.fields.insert(field, merged);
            }
            a
        })
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
struct FieldKey {
    field: Field,
    arity: Option<usize>,
}

fn field_key(toa: &Toa, field: Field) -> FieldKey {
    FieldKey { field, arity: matches!(field, Field::Frame).then_some(primary_arity(&toa.body).0) }
}

fn model_for_toa<'a>(
    models: &'a HashMap<FieldKey, LogisticRegression>,
    toa: &Toa,
    field: Field,
) -> &'a LogisticRegression {
    let key = field_key(toa, field);
    models
        .get(&key)
        .or_else(|| models.get(&FieldKey { field, arity: None }))
        .expect("final model exists")
}

fn calibration_for_field(
    calibrations: &HashMap<Field, Calibration>,
    field: Field,
) -> Option<&Calibration> {
    calibrations.get(&field)
}

fn al_item_priority(
    decoded: &DecodedMetadata,
    toa: &Toa,
    calibrations: &HashMap<Field, Calibration>,
) -> f64 {
    let mut expected_errors = 0.;
    for field in Field::ALL {
        if field.get(toa).is_some() {
            continue;
        }
        let raw_confidence = decoded.get(field).confidence;
        let confidence = calibration_for_field(calibrations, field)
            .map_or(raw_confidence, |calibration| calibration.calibrate(raw_confidence));
        expected_errors += 1. - confidence;
    }
    expected_errors
}

fn metadata_value_equal(field: Field, predicted: &str, actual: &str) -> bool {
    match field {
        Field::Distribution => predicted.split_whitespace().eq(actual.split_whitespace()),
        _ => predicted == actual,
    }
}

fn is_complete_annotated(toa: &Toa) -> bool {
    Field::ALL.iter().all(|&field| {
        field.get(toa).is_some_and(|value| field_training_value_valid(toa, field, value))
    })
}

fn write_top_tokens(
    out: &mut impl io::Write,
    field: Field,
    model: &LogisticRegression,
    token_counts: &HashMap<String, usize>,
    n: usize,
) -> io::Result<()> {
    writeln!(out, "{}:", field.name())?;
    for (class_name, tokens) in model.top_tokens_per_class(n) {
        let formatted: Vec<String> = tokens
            .iter()
            .map(|(token, weight)| {
                let count = token_counts.get(token).copied().unwrap_or(0);
                format!("{weight:4.2} {count:5} {token}")
            })
            .collect();
        writeln!(out, "  {class_name:12} {}", formatted.join("\n               "))?;
    }
    writeln!(out)
}

#[derive(Clone)]
struct QueueItem {
    priority: f64,
    head: String,
    id: String,
    date: String,
    body: String,
    fields: Vec<String>,
    missing: Vec<Field>,
}

pub fn run(dict: &[Toa]) -> io::Result<()> {
    println!("\nguessing (v3: metadata-masked + constrained decoding)");
    let start = Instant::now();
    fs::create_dir_all("data")?;
    let mut out = fs::File::create("data/guesses.txt")?;

    let base_count = dict.iter().filter(|toa| base_candidate(toa)).count();
    let arity_inconsistent = dict
        .iter()
        .filter(|toa| {
            !toa.warn
                && toa.scope == "en"
                && !toa.head.ends_with('-')
                && (1 ..= 3).contains(&primary_arity(&toa.body).0)
                && !arity_metadata_consistent(toa)
        })
        .count();
    let frame_arity_mismatches = dict
        .iter()
        .filter(|toa| {
            base_candidate(toa)
                && toa.frame.as_deref().is_some_and(|frame| {
                    frame.split_whitespace().count() != primary_arity(&toa.body).0
                })
        })
        .count();
    let distribution_arity_mismatches = dict
        .iter()
        .filter(|toa| {
            base_candidate(toa)
                && toa.distribution.as_deref().is_some_and(|distribution| {
                    distribution.split_whitespace().count() != primary_arity(&toa.body).0
                })
        })
        .count();
    let invalid_values =
        dict.iter().filter(|toa| base_candidate(toa) && !annotation_values_valid(toa)).count();
    let constraint_conflicts = dict
        .iter()
        .filter(|toa| {
            base_candidate(toa)
                && annotation_values_valid(toa)
                && !metadata_constraints_compatible_toa(toa)
        })
        .count();

    let eligible: Vec<&Toa> = dict
        .iter()
        .filter(|toa| base_candidate(toa) && metadata_constraints_compatible_toa(toa))
        .collect();
    let complete: Vec<&Toa> =
        eligible.iter().copied().filter(|toa| is_complete_annotated(toa)).collect();

    writeln!(out, "=== 10-FOLD CV ===")?;
    writeln!(out, "base candidates: {base_count}")?;
    writeln!(out, "eligible training entries: {}", eligible.len())?;
    writeln!(out, "complete constraint-compatible CV examples: {}", complete.len())?;
    writeln!(
        out,
        "entries with body/frame/distribution arity inconsistencies: {arity_inconsistent} \
         (reported, never rewritten)"
    )?;
    writeln!(out, "  frame/body arity mismatches: {frame_arity_mismatches}")?;
    writeln!(out, "  distribution/body arity mismatches: {distribution_arity_mismatches}")?;
    for field in Field::ALL {
        writeln!(
            out,
            "  {} usable training labels: {}",
            field.name(),
            field_examples(dict, field).len()
        )?;
    }
    writeln!(out, "entries with invalid present metadata values excluded: {invalid_values}")?;
    writeln!(
        out,
        "entries violating the supplied hard constraints excluded: {constraint_conflicts}"
    )?;
    writeln!(out, "feature_flags: {:?}", features())?;
    writeln!(out)?;
    let annotation_issues = dict
        .iter()
        .filter(|toa| {
            !toa.warn
                && toa.scope == "en"
                && !toa.head.ends_with('-')
                && (1 ..= 3).contains(&primary_arity(&toa.body).0)
                && (!arity_metadata_consistent(toa)
                    || !annotation_values_valid(toa)
                    || !metadata_constraints_compatible_toa(toa))
        })
        .collect_vec();
    writeln!(out, "=== ANNOTATION ISSUES ({}) ===", annotation_issues.len())?;
    for toa in annotation_issues {
        writeln!(
            out,
            "{} #{}:\n    body_arity={} outside_parentheses={} frame_arity={:?} \
             distribution_arity={:?}\n    arity_ok={} values_ok={} constraints_ok={}\n    \
             frame={:?} distribution={:?} pronoun={:?} subject={:?}\n  {}",
            toa.head,
            toa.id,
            primary_arity(&toa.body).0,
            primary_arity_outside_parentheses(&toa.body),
            toa.frame.as_deref().map(|value| value.split_whitespace().count()),
            toa.distribution.as_deref().map(|value| value.split_whitespace().count()),
            arity_metadata_consistent(toa),
            annotation_values_valid(toa),
            metadata_constraints_compatible_toa(toa),
            toa.frame,
            toa.distribution,
            toa.pronoun,
            toa.subject,
            toa.body
        )?;
    }
    writeln!(out)?;
    writeln!(out, "metadata_visibility: NONE (frame, distribution, pronoun, subject)")?;
    writeln!(out)?;

    println!("- joint production-shaped cross-validation");
    let cv = grouped_joint_cv(&complete, &eligible, 10);
    if cv.joint_total == 0 {
        writeln!(out, "CV unavailable: no complete, valid examples")?;
    }
    writeln!(
        out,
        "joint exact accuracy: constrained {:5.1}% ({}/{}); independent {:5.1}%",
        percentage(cv.joint_correct, cv.joint_total),
        cv.joint_correct,
        cv.joint_total,
        percentage(cv.raw_joint_correct, cv.joint_total)
    )?;
    writeln!(out, "CV decode failures: {}", cv.decode_failures)?;

    let mut calibrations = HashMap::<Field, Calibration>::new();
    for field in Field::ALL {
        let report = cv.fields.get(&field).cloned().unwrap_or_default();
        let pct = percentage(report.correct, report.total);
        let raw_pct = percentage(report.raw_correct, report.total);
        writeln!(
            out,
            "{}: constrained {:5.1}% ({}/{}); independent {:5.1}%",
            field.name(),
            pct,
            report.correct,
            report.total,
            raw_pct
        )?;

        if matches!(field, Field::Frame) {
            let mut arities = report.per_arity.iter().collect::<Vec<_>>();
            arities.sort_by_key(|(arity, _)| **arity);
            for (arity, (correct, total)) in arities {
                writeln!(
                    out,
                    "  arity {arity:<2} {:5.1}% ({correct}/{total})",
                    percentage(*correct, *total)
                )?;
            }
        }

        if matches!(field, Field::Distribution) {
            writeln!(
                out,
                "  per-slot: {:5.1}% ({}/{})",
                percentage(report.slot_correct, report.slot_total),
                report.slot_correct,
                report.slot_total
            )?;
            let mut slots = report.per_slot.iter().collect::<Vec<_>>();
            slots.sort_by_key(|(slot, _)| **slot);
            for (slot, (correct, total)) in slots {
                writeln!(
                    out,
                    "  slot {:<2} {:5.1}% ({correct}/{total})",
                    slot + 1,
                    percentage(*correct, *total)
                )?;
            }
        }

        writeln!(
            out,
            "  constraint effects: changed {}, corrected {}, worsened {}",
            report.changed, report.corrected, report.worsened
        )?;
        let macro_recall = if report.per_class.is_empty() {
            0.
        } else {
            report
                .per_class
                .values()
                .map(|(correct, total)| percentage(*correct, *total))
                .sum::<f64>()
                / report.per_class.len() as f64
        };
        writeln!(
            out,
            "  macro class recall: {:5.1}% ({} classes)",
            macro_recall,
            report.per_class.len()
        )?;
        let mut classes = report.per_class.iter().collect::<Vec<_>>();
        classes.sort_by_key(|(class, _)| (*class).clone());
        for (class, (correct, total)) in classes {
            writeln!(
                out,
                "  {class:12} {:5.1}% ({correct}/{total})",
                percentage(*correct, *total)
            )?;
        }
        let mut common_confusions = report
            .confusions
            .iter()
            .filter(|((actual, predicted), _)| actual != predicted)
            .collect::<Vec<_>>();
        common_confusions.sort_by(|left, right| right.1.cmp(left.1));
        common_confusions.truncate(8);
        if !common_confusions.is_empty() {
            writeln!(out, "  most common confusions (actual -> predicted):")?;
            for ((actual, predicted), count) in common_confusions {
                writeln!(out, "    {actual} -> {predicted}: {count}")?;
            }
        }
        calibrations.insert(field, Calibration::fit(report.calibration_data, 20));
        writeln!(out)?;
    }

    println!("- rule-based baselines");
    let frame_examples = field_examples(dict, Field::Frame);
    let heuristic_frame = frame_examples
        .iter()
        .filter(|toa| {
            let guessed = guess_frame_heuristic(&toa.body, primary_arity(&toa.body).0);
            toa.frame.as_deref() == Some(guessed.as_str())
        })
        .count();
    let distribution_examples = field_examples(dict, Field::Distribution);
    let heuristic_distribution = distribution_examples
        .iter()
        .filter(|toa| {
            let guessed = guess_distribution_heuristic(toa, primary_arity(&toa.body).0);
            toa.distribution.as_deref() == Some(guessed.as_str())
        })
        .count();
    writeln!(out, "=== RULE-BASED BASELINES ===")?;
    writeln!(
        out,
        "frame heuristic: {:5.1}% ({}/{})",
        percentage(heuristic_frame, frame_examples.len()),
        heuristic_frame,
        frame_examples.len()
    )?;
    writeln!(
        out,
        "distribution heuristic: {:5.1}% ({}/{})",
        percentage(heuristic_distribution, distribution_examples.len()),
        heuristic_distribution,
        distribution_examples.len()
    )?;
    writeln!(out)?;

    println!("- fitting final models");
    let models = fit_models(&eligible);

    writeln!(out, "=== TOP TOKENS ===")?;
    writeln!(out, "frame (pooled across arities):")?;
    write_top_tokens(
        &mut out,
        Field::Frame,
        &models[&FieldKey { field: Field::Frame, arity: None }],
        &token_entry_counts(dict, Field::Frame, None),
        10,
    )?;

    let mut frame_arities: Vec<usize> = models
        .keys()
        .filter_map(|key| (key.field == Field::Frame).then_some(key.arity).flatten())
        .collect();
    frame_arities.sort_unstable();
    for arity in frame_arities {
        writeln!(out, "frame (arity {arity}):")?;
        write_top_tokens(
            &mut out,
            Field::Frame,
            &models[&FieldKey { field: Field::Frame, arity: Some(arity) }],
            &token_entry_counts(dict, Field::Frame, Some(arity)),
            10,
        )?;
    }
    for field in [Field::Distribution, Field::Pronoun, Field::Subject] {
        write_top_tokens(
            &mut out,
            field,
            &models[&FieldKey { field, arity: None }],
            &token_entry_counts(dict, field, None),
            10,
        )?;
    }

    writeln!(out, "=== CALIBRATION (AFTER CONSTRAINED OOF DECODING) ===")?;
    for field in Field::ALL {
        writeln!(out, "{}:", field.name())?;
        if let Some(calibration) = calibrations.get(&field) {
            for &(raw, calibrated) in &calibration.breakpoints {
                writeln!(out, "  raw {:.0}% -> {:.0}%", raw * 100., calibrated * 100.)?;
            }
        }
    }
    writeln!(out)?;

    println!("- generating missing metadata guesses");
    writeln!(out, "=== GUESSES FOR ENTRIES NEEDING METADATA ===")?;

    let mut queue = Vec::<QueueItem>::new();
    let mut blocked = Vec::<String>::new();
    for toa in dict.iter().filter(|toa| {
        base_candidate(toa) && Field::ALL.iter().any(|&field| field.get(toa).is_none())
    }) {
        // Do not guess around a structurally inconsistent annotation. The
        // body is the arity reference; the user must resolve the existing
        // metadata manually before this entry becomes guessable.
        if !arity_metadata_consistent(toa) {
            blocked.push(format!(
                "{} #{}: frame/distribution arity does not match body (body={}, frame={:?}, \
                 distribution={:?}); manual review required",
                toa.head,
                toa.id,
                primary_arity(&toa.body).0,
                toa.frame.as_deref().map(|value| value.split_whitespace().count()),
                toa.distribution.as_deref().map(|value| value.split_whitespace().count())
            ));
            continue;
        }

        if !annotation_values_valid(toa) || !metadata_constraints_compatible_toa(toa) {
            blocked.push(format!(
                "{} #{}: present metadata is invalid or violates a supplied constraint",
                toa.head, toa.id
            ));
            continue;
        }

        let scores = score_entry(toa, &models);
        let decoded = match constrained_decode(
            &scores,
            KnownMetadata::from_toa(toa),
            primary_arity(&toa.body).0,
        ) {
            Ok(decoded) => decoded,
            Err(error) => {
                blocked.push(format!("{} #{}: {error}", toa.head, toa.id));
                continue;
            }
        };

        let mut fields = Vec::new();
        let mut missing = Vec::new();
        for field in Field::ALL {
            if field.get(toa).is_some() {
                continue;
            }
            let guess = decoded.get(field);
            let calibration = calibrations.get(&field);
            let confidence = calibration
                .map_or(guess.confidence, |calibration| calibration.calibrate(guess.confidence));
            let feature_sets = field_feature_tokens(toa, field);
            let model = model_for_toa(&models, toa, field);
            let oov = field_oov_rate(&feature_sets, model);
            fields.push(format!(
                "  {} = {} ({:.0}%, oov {:.0}%)",
                field.name(),
                guess.value,
                confidence * 100.,
                oov * 100.
            ));
            missing.push(field);
        }

        let priority = al_item_priority(&decoded, toa, &calibrations);
        queue.push(QueueItem {
            priority,
            head: toa.head.clone(),
            id: toa.id.clone(),
            date: toa.date.get(.. 10).unwrap_or(&toa.date).to_string(),
            body: toa.body.clone(),
            fields,
            missing,
        });
    }

    queue.sort_by(|left, right| {
        right.priority.partial_cmp(&left.priority).unwrap_or(Ordering::Equal)
    });
    let mut per_field_count = HashMap::<Field, usize>::new();
    for item in &queue {
        for field in &item.missing {
            *per_field_count.entry(*field).or_insert(0) += 1;
        }
        writeln!(
            out,
            "{} #{} {} priority={:.2} ->\n{}\n  {}",
            item.head,
            item.id,
            item.date,
            item.priority,
            item.fields.join("\n"),
            item.body
        )?;
    }

    writeln!(out)?;
    writeln!(out, "=== ENTRIES BLOCKED FROM GUESSING ===")?;
    for item in &blocked {
        writeln!(out, "{item}")?;
    }
    writeln!(out)?;
    writeln!(out, "entries needing metadata: {}", queue.len())?;
    writeln!(out, "entries blocked: {}", blocked.len())?;
    for field in Field::ALL {
        writeln!(
            out,
            "  {} missing: {}",
            field.name(),
            per_field_count.get(&field).copied().unwrap_or(0)
        )?;
    }

    eprintln!("- done guessing {} in {:?}", queue.len(), start.elapsed());
    Ok(())
}

fn percentage(correct: usize, total: usize) -> f64 {
    if total == 0 { 0. } else { 100. * correct as f64 / total as f64 }
}

#[cfg(test)]
mod constraint_tests {
    use super::*;

    #[test]
    fn arity_detection_handles_dictionary_punctuation() {
        assert_eq!(primary_arity("▯ expresses love (i.e. love via longing) towards ▯.").0, 2);
        assert_eq!(primary_arity("▯ may modify/... ▯ (has write permissions)").0, 2);
        assert_eq!(primary_arity("▯ observes statute/custom/holiday, etc. for ▯").0, 2);
        assert_eq!(primary_arity("▯ is a knuckle; ▯ is a finger or toe joint.").0, 1);
        assert_eq!(primary_arity("▯ is beautifully sad; ▯ is sadness-inducing.").0, 1);
    }

    #[test]
    fn parenthetical_placeholders_are_reported_separately() {
        let body = "▯ is the number satisfying property ▯ (among ▯).";
        assert_eq!(primary_arity(body).0, 3);
        assert_eq!(primary_arity_outside_parentheses(body), 2);
    }

    #[test]
    fn question_alternatives_do_not_add_placeholder_counts() {
        assert_eq!(primary_arity("What does ▯ sound like? How does ▯ sound?").0, 1);
        assert_eq!(primary_arity("What does ▯ taste like? How does ▯ taste?").0, 1);
        assert_eq!(primary_arity("What does ▯ look like? How does ▯ look?").0, 1);
        assert_eq!(primary_arity("What is ▯ like? What impressions does ▯ give off?").0, 1);
    }

    #[test]
    fn semicolon_alternatives_do_not_add_placeholder_counts() {
        assert_eq!(
            primary_arity("▯ is beautifully sad; ▯ is both beautiful and sadness-inducing.").0,
            1
        );
        assert_eq!(primary_arity("▯ is a beech mushroom. ▯ is Hypsizygus tessulatus.").0, 1);
        assert_eq!(primary_arity("▯ is a knuckle; ▯ is a finger or toe joint.").0, 1);
    }

    #[test]
    fn punctuation_segments_keep_the_largest_single_definition() {
        assert_eq!(primary_arity("▯ expresses love towards ▯; ▯ is love.").0, 2);
        assert_eq!(primary_arity("▯ and ▯ are in relation ▯ with the same things.").0, 3);
        assert_eq!(primary_arity("▯ is a thing (i.e. a concept). ▯ is a something.").0, 1);
    }

    #[test]
    fn abbreviations_do_not_split_a_definition() {
        assert_eq!(primary_arity("▯ expresses love (i.e. love via longing) towards ▯.").0, 2);
        assert_eq!(primary_arity("▯ is a fruit, etc. ▯ may be edible.").0, 2);
        assert_eq!(primary_arity("▯ is e.g. a tree. ▯ is a plant.").0, 1);
    }

    #[test]
    fn parenthetical_examples_and_abbreviations_keep_all_slots() {
        assert_eq!(primary_arity("▯ is an L2 / non-native language of ▯.").0, 2);
        assert_eq!(primary_arity("▯ observes statute/custom/holiday, etc. for ▯").0, 2);
    }

    #[test]
    fn arity_validation_requires_every_present_field_to_match_the_body() {
        assert!(arity_values_consistent(2, Some("c 1i"), Some("d n")));
        assert!(!arity_values_consistent(2, Some("c"), Some("d n")));
        assert!(!arity_values_consistent(2, Some("c 1i"), Some("d")));
        assert!(!arity_values_consistent(2, Some("c"), Some("d")));
        assert!(arity_values_consistent(2, Some("c 1i"), None));
        assert!(arity_values_consistent(2, None, Some("d n")));
        assert!(arity_values_consistent(2, None, None));
    }

    #[test]
    fn raı_pronoun_is_retained_but_not_generalized() {
        assert!(pronoun_annotation_valid("raı", "ráı"));
        assert!(!pronoun_annotation_valid("other", "ráı"));
        assert!(!VALID_PRONOUNS.contains(&"ráı"));
    }

    #[test]
    fn pronoun_constraint_is_one_way() {
        assert!(!metadata_constraints_compatible(&KnownMetadata {
            pronoun: Some("hó"),
            subject: Some("sE"),
            ..KnownMetadata::default()
        }));
        assert!(!metadata_constraints_compatible(&KnownMetadata {
            pronoun: Some("máq"),
            subject: Some("sP"),
            ..KnownMetadata::default()
        }));
        assert!(metadata_constraints_compatible(&KnownMetadata {
            pronoun: Some("hó"),
            subject: Some("sA"),
            ..KnownMetadata::default()
        }));
        assert!(metadata_constraints_compatible(&KnownMetadata {
            pronoun: Some("tá"),
            subject: Some("sE"),
            ..KnownMetadata::default()
        }));
        // sA/sI do not force either of the two specially constrained pronouns.
        assert!(metadata_constraints_compatible(&KnownMetadata {
            pronoun: Some("tá"),
            subject: Some("sA"),
            ..KnownMetadata::default()
        }));
    }

    #[test]
    fn frame_distribution_arity_is_validated_separately_from_slot_constraints() {
        // The slot constraint cannot compare different slot positions. The
        // strict body/frame/distribution arity validator handles this case.
        assert!(metadata_constraints_compatible(&KnownMetadata {
            frame: Some("c 1i"),
            distribution: Some("n"),
            ..KnownMetadata::default()
        }));
        assert!(!arity_values_consistent(2, Some("c 1i"), Some("n")));
    }

    #[test]
    fn frame_distribution_constraint_is_one_way() {
        assert!(!metadata_constraints_compatible(&KnownMetadata {
            frame: Some("c 1i"),
            distribution: Some("d n"),
            ..KnownMetadata::default()
        }));
        assert!(metadata_constraints_compatible(&KnownMetadata {
            frame: Some("c 1i"),
            distribution: Some("d d"),
            ..KnownMetadata::default()
        }));
        assert!(metadata_constraints_compatible(&KnownMetadata {
            frame: Some("c"),
            distribution: Some("n"),
            ..KnownMetadata::default()
        }));
        assert!(metadata_constraints_compatible(&KnownMetadata {
            frame: Some("c"),
            distribution: Some("d"),
            ..KnownMetadata::default()
        }));
    }

    #[test]
    fn frame_distribution_decoder_rejects_known_arity_mismatches() {
        let scores = EntryScores {
            frame: ClassScores::default(),
            distribution: vec![ClassScores::default()],
            pronoun: ClassScores::default(),
            subject: ClassScores::default(),
        };

        assert!(decode_frame_distribution(&scores, Some("c c"), None, 1).is_err());
        assert!(decode_frame_distribution(&scores, None, Some("d d"), 1).is_err());
        assert!(decode_frame_distribution(&scores, Some("c"), Some("d d"), 1).is_err());
    }
}
