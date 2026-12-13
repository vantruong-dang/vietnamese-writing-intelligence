//! Parity 2 tầng với `parity_vectors.json` do `export_vsm.py` sinh ra.
//!
//! Tầng 0: tokenizer + feature IDs phải khớp tuyệt đối.
//! Tầng 1: logits, p_typo và candidate scores khớp với max |Δ| < 1e-3.

use std::path::PathBuf;

use vsm_v1_runtime::{Scratch, VsmModel};

fn research_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

#[test]
fn parity_vectors() {
    let vsm_path = research_dir().join("data").join("vsm").join("d2.vsm");
    let parity_path = research_dir().join("parity_vectors.json");
    if !vsm_path.exists() || !parity_path.exists() {
        eprintln!(
            "skip parity: thiếu {} hoặc {}",
            vsm_path.display(),
            parity_path.display()
        );
        return;
    }

    let bytes = std::fs::read(&vsm_path).expect("đọc .vsm");
    let model = VsmModel::load(&bytes).expect("parse .vsm");
    let header = model.header();
    let mut scratch = Scratch::new(
        header.max_seq_len,
        header.d_emb,
        header.d_model,
        header.d_ff,
    );

    let text = std::fs::read_to_string(&parity_path).expect("đọc parity json");
    let json: serde_json::Value = serde_json::from_str(&text).expect("parse json");
    let sentences = json["sentences"].as_array().expect("sentences");

    let mut max_logit = 0.0f32;
    let mut max_prob = 0.0f32;
    let mut max_candidate = 0.0f32;
    let mut checked = 0usize;

    for (sentence_idx, sentence) in sentences.iter().enumerate() {
        let tokens: Vec<&str> = sentence["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str().unwrap())
            .collect();
        let t_len = model.forward(&tokens, &mut scratch).expect("forward");
        assert_eq!(t_len, tokens.len());

        let expected_ids: Vec<usize> = sentence["token_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_u64().unwrap() as usize)
            .collect();
        let expected_onset: Vec<usize> = sentence["onset"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_u64().unwrap() as usize)
            .collect();
        let expected_tone: Vec<usize> = sentence["tone"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_u64().unwrap() as usize)
            .collect();
        let expected_rime: Vec<Vec<u32>> = sentence["rime"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                row.as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_u64().unwrap() as u32)
                    .collect()
            })
            .collect();
        let expected_shape: Vec<Vec<f32>> = sentence["shape"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| {
                row.as_array()
                    .unwrap()
                    .iter()
                    .map(|value| value.as_f64().unwrap() as f32)
                    .collect()
            })
            .collect();

        // Tầng 0: bit-exact.
        for i in 0..t_len {
            let feat = scratch.features[i];
            assert_eq!(
                feat.token_id, expected_ids[i],
                "câu {sentence_idx} token {i}: token_id"
            );
            assert_eq!(
                feat.onset_id, expected_onset[i],
                "câu {sentence_idx} token {i}: onset"
            );
            assert_eq!(
                feat.tone as usize, expected_tone[i],
                "câu {sentence_idx} token {i}: tone"
            );
            assert_eq!(
                feat.rime.as_slice(),
                expected_rime[i].as_slice(),
                "câu {sentence_idx} token {i}: rime"
            );
            for k in 0..8 {
                assert!(
                    (feat.shape[k] - expected_shape[i][k]).abs() < 1e-6,
                    "câu {sentence_idx} token {i} shape[{k}]: {} vs {}",
                    feat.shape[k],
                    expected_shape[i][k]
                );
            }
        }

        // Tầng 1: logits + p_typo.
        let expected_logits = sentence["logits"].as_array().unwrap();
        let expected_prob = sentence["p_typo"].as_array().unwrap();
        for t in 0..t_len {
            let logits = &expected_logits[t].as_array().unwrap();
            let max = (0..3)
                .map(|c| scratch.logits[t * 3 + c])
                .fold(f32::NEG_INFINITY, f32::max);
            let mut denom = 0.0f32;
            for c in 0..3 {
                denom += (scratch.logits[t * 3 + c] - max).exp();
            }
            for c in 0..3 {
                let expected = logits[c].as_f64().unwrap() as f32;
                max_logit = max_logit.max((scratch.logits[t * 3 + c] - expected).abs());
            }
            let prob = (scratch.logits[t * 3 + 1] - max).exp() / denom;
            let expected = expected_prob[t].as_f64().unwrap() as f32;
            max_prob = max_prob.max((prob - expected).abs());
        }

        // Tầng 1: candidate scores.
        for candidate in sentence["candidates"].as_array().unwrap() {
            let position = candidate["position"].as_u64().unwrap() as usize;
            let cand_tokens: Vec<&str> = candidate["tokens"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap())
                .collect();
            let expected: Vec<f32> = candidate["scores"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_f64().unwrap() as f32)
                .collect();
            let hidden = model.hidden(&scratch, position).to_vec();
            let mut out = vec![0.0f32; cand_tokens.len()];
            model.score_candidates(&hidden, &cand_tokens, &mut scratch, &mut out);
            for (got, want) in out.iter().zip(expected.iter()) {
                max_candidate = max_candidate.max((got - want).abs());
            }
        }
        checked += 1;
    }

    println!(
        "parity {checked}/{} câu | max logit Δ={max_logit:.6} | max p Δ={max_prob:.6} | max candidate Δ={max_candidate:.6}",
        sentences.len()
    );
    assert_eq!(checked, 15, "phải chấm đủ 15 câu");
    assert!(max_logit < 1e-3, "logit lệch {max_logit}");
    assert!(max_prob < 1e-3, "p_typo lệch {max_prob}");
    assert!(max_candidate < 1e-3, "candidate lệch {max_candidate}");
}
