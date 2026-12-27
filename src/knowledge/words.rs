//! Search by keywords: the words of a text without their endings, and how well passages match a query (BM25).

use crate::store::{Hit, Language, WordHit};
use rust_stemmers::{Algorithm, Stemmer};
use std::collections::HashMap;
use uuid::Uuid;

/// Words that nearly every text has. They say nothing and would make a search slow.
const GERMAN: &str = "aber als am an auch auf aus bei bin bis das dass dem den der des die durch ein eine einem \
    einen einer eines er es für hat ich ihr im in ist kann man mein mit nach nicht noch nur oder sein sich sie sind \
    so über um und uns unter vom von vor war was welche welcher welches wenn wer wie wir wird wo zu zum zur";
const ENGLISH: &str = "a about an and are as at be by can do does for from has have how i if in into is it its me my \
    not of on or our that the their there these this to was we were what when where which who why will with you your";

/// The words of a text as hashes, each as often as it occurs.
pub fn words(text: &str, language: Language) -> Vec<i64> {
    let (stemmer, ignored) = match language {
        Language::German => (Some(Stemmer::create(Algorithm::German)), GERMAN),
        Language::English => (Some(Stemmer::create(Algorithm::English)), ENGLISH),
        Language::Other => (None, ""),
    };
    let ignored: std::collections::HashSet<_> = ignored.split_whitespace().collect();
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .filter(|word| !ignored.contains(word.as_str()))
        .map(|word| match &stemmer {
            Some(stemmer) => hash(&stemmer.stem(&word)),
            None => hash(&word),
        })
        .collect()
}

pub fn count(words: &[i64]) -> HashMap<i64, i32> {
    let mut counts = HashMap::new();
    for word in words {
        *counts.entry(*word).or_default() += 1;
    }
    counts
}

/// FNV-1a. It is stored, so it must never change.
fn hash(word: &str) -> i64 {
    let hash = word.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    hash.cast_signed()
}

/// The best passages of a topic, given for each word of the query the passages that have it.
pub fn rank(found: &[Vec<WordHit>], passages: i64, words: i64, limit: usize) -> Vec<Hit> {
    const FREQUENCY: f32 = 1.2;
    const LENGTH: f32 = 0.75;
    let average = (words as f32 / passages.max(1) as f32).max(1.0);
    let mut scores: HashMap<(Uuid, i32), f32> = HashMap::new();
    for hits in found {
        let rarity =
            (1.0 + (passages as f32 - hits.len() as f32 + 0.5).max(0.0) / (hits.len() as f32 + 0.5)).ln();
        for hit in hits {
            let count = hit.count as f32;
            let length = 1.0 - LENGTH + LENGTH * hit.total as f32 / average;
            *scores.entry((hit.document_id, hit.number)).or_default() +=
                rarity * count * (FREQUENCY + 1.0) / (count + FREQUENCY * length);
        }
    }
    let mut hits: Vec<_> =
        scores.into_iter().map(|((document, number), score)| Hit { document, number, score }).collect();
    hits.sort_by(|a, b| {
        b.score.total_cmp(&a.score).then((a.document, a.number).cmp(&(b.document, b.number)))
    });
    hits.truncate(limit);
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endings_and_small_words_do_not_matter() {
        let same = |a, b, language| assert_eq!(words(a, language), words(b, language), "{a} / {b}");
        same("The tax rules in Europe", "taxes, RULE: europe", Language::English);
        same("die Steuern", "Steuer", Language::German);
        same("§ 13b", "13b", Language::Other);
        assert_ne!(words("taxes", Language::Other), words("tax", Language::Other));
    }

    #[test]
    fn rare_words_and_short_passages_count_more() {
        let [a, b, c] = [1, 2, 3].map(Uuid::from_u128);
        let hit = |document_id, total| WordHit { document_id, number: 0, count: 1, total };
        let common = vec![hit(a, 10), hit(b, 10), hit(c, 5)];
        let rare = vec![hit(b, 10)];
        let order = |found: &[Vec<WordHit>]| -> Vec<_> {
            rank(found, 3, 25, 9).into_iter().map(|hit| hit.document).collect()
        };
        assert_eq!(order(&[common, rare]), [b, c, a]);
        assert!(order(&[vec![]]).is_empty());
    }
}
