use super::*;
use model::Model;
use serde_json::Value;

#[path = "../examples/bert_reference.rs"]
#[allow(dead_code)]
mod independent;

#[test]
fn operation_budget_is_aggregate() {
    let rows = vec![vec![1; 64]; 4];
    assert!(admit(&rows[..1], 384, 1536, 6).is_ok());
    assert!(admit(&rows, 384, 1536, 6).is_err());
}

#[test]
fn asymmetric_two_layer_graph_matches_scalar() {
    let mut h = json!({});
    let mut data = vec![];
    let mut state = 73u32;
    let mut add = |name: &str, dims: &[usize]| {
        let offset = data.len();
        for _ in 0..dims.iter().product::<usize>() {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            let gain = if name.ends_with("LayerNorm.weight") {
                1.
            } else {
                0.
            };
            let x = (state >> 16) as f32 / 131072. - 0.25 + gain;
            data.extend(x.to_le_bytes());
        }
        h[name] = json!({"dtype":"F32","shape":dims,"data_offsets":[offset,data.len()]});
    };
    add("embeddings.word_embeddings.weight", &[7, 10]);
    add("embeddings.position_embeddings.weight", &[6, 10]);
    add("embeddings.token_type_embeddings.weight", &[2, 10]);
    add("embeddings.LayerNorm.weight", &[10]);
    add("embeddings.LayerNorm.bias", &[10]);
    for i in 0..2 {
        for (name, output, input) in [
            ("attention.self.query", 10, 10),
            ("attention.self.key", 10, 10),
            ("attention.self.value", 10, 10),
            ("attention.output.dense", 10, 10),
            ("intermediate.dense", 13, 10),
            ("output.dense", 10, 13),
        ] {
            add(
                &format!("encoder.layer.{i}.{name}.weight"),
                &[output, input],
            );
            add(&format!("encoder.layer.{i}.{name}.bias"), &[output]);
        }
        for name in ["attention.output.LayerNorm", "output.LayerNorm"] {
            for kind in ["weight", "bias"] {
                add(&format!("encoder.layer.{i}.{name}.{kind}"), &[10]);
            }
        }
    }
    let b = pack(&h.to_string(), &data);
    let m = Model::load(&b[..], 7, 2, 2).unwrap();
    for ids in [&[1, 3, 2][..], &[1, 4, 6, 3, 2][..]] {
        let (actual, stages) = m.encode(ids).unwrap();
        let (expected, control) = independent::compare_input(&b, 2, ids).unwrap();
        assert_eq!(actual.len(), expected.len());
        assert_eq!(stages.len(), control.len());
        for (&value, reference) in actual.iter().zip(expected) {
            assert!((value as f64 / 1e7 - reference).abs() < 2e-6);
        }
        for (row, target) in stages.iter().zip(control) {
            for (j, &value) in row.iter().enumerate() {
                assert!((value as f64 / 1e7 - target["values"][j].as_f64().unwrap()).abs() < 1e-5);
            }
        }
    }
}

#[test]
fn basic_words_and_greedy_pieces() {
    let v = vocabulary("[UNK]\n[CLS]\n[SEP]\na\nab\n##b\n##bc\n!\n").unwrap();
    // Greedy ab fails at c. Do not recover with a + ##bc or leak a partial token.
    let x = input(br#"[["abb","!"],["abc","a"]]"#.as_slice(), &v).unwrap();
    assert_eq!(x, [vec![1, 4, 5, 7, 2], vec![1, 0, 3, 2]]);
    assert!(vocabulary("[UNK]\n[CLS]\n[SEP]\na\na").is_err());
    assert!(vocabulary("[CLS]\n[SEP]").is_err());
}

#[test]
fn closed_text_domain_and_whole_input_limits() {
    let v = vocabulary("[UNK]\n[CLS]\n[SEP]\na\n##a").unwrap();
    for req in [
        "[]",
        "[[]]",
        r#"[["Hello"]]"#,
        r#"[["a."]]"#,
        r#"[["[CLS]"]]"#,
        r#"[["é"]]"#,
        "[[1]]",
        r#"[[" "]]"#,
    ] {
        assert!(input(req.as_bytes(), &v).is_err(), "{req}");
    }
    assert!(input(&[b' '; 65537][..], &v).is_err());
    let row = vec!["a".repeat(100), "a".repeat(26)];
    assert_eq!(wordpiece(&v, &row).unwrap().len(), 128);
    assert!(wordpiece(&v, &["a".repeat(101)]).is_err());
    assert!(wordpiece(&v, &["a".repeat(100), "a".repeat(27)]).is_err());
    assert!(input(serde_json::to_vec(&vec![row; 3]).unwrap().as_slice(), &v).is_err());
    assert!(input(serde_json::to_vec(&vec![["a"]; 9]).unwrap().as_slice(), &v).is_err());
}

#[test]
fn full_attention_has_separate_heads_and_future_keys() {
    let out = network::attention(
        &[1., 0., 0., 1.],
        &[0., 0., 3f32.ln(), 3f32.ln()],
        &[0., 2., 4., 10.],
        2,
        2,
    )
    .unwrap();
    for (x, y) in out.iter().zip([3., 6., 2., 8.]) {
        assert!((x - y).abs() < 1e-6);
    }
    let out = network::attention(
        &[1., 1., 0., 0.],
        &[0., 0., std::f32::consts::SQRT_2 * 3f32.ln(), 0.],
        &[0., 2., 4., 10.],
        2,
        1,
    )
    .unwrap();
    assert!((out[0] - 3.).abs() < 1e-6);
    assert!(network::attention(&[f32::MAX], &[2.], &[1.], 1, 1).is_err());
}

fn tiny() -> (Value, Vec<u8>) {
    let mut h = json!({"__metadata__":{"format":"pt"}});
    let mut data = vec![];
    let mut add = |key: &str, s: &[usize], val: f32| {
        let first = data.len();
        for i in 0..s.iter().product::<usize>() {
            let x = if key.contains("word_embeddings") {
                if i % 8 < 4 { -1f32 } else { 1. }
            } else {
                val
            };
            data.extend(x.to_le_bytes());
        }
        h[key] = json!({"shape":s,"dtype":"F32","data_offsets":[first,data.len()]});
    };
    add("embeddings.word_embeddings.weight", &[5, 8], 0.);
    add("embeddings.position_embeddings.weight", &[4, 8], 0.);
    add("embeddings.token_type_embeddings.weight", &[2, 8], 0.);
    for n in [
        "embeddings.LayerNorm",
        "encoder.layer.0.attention.output.LayerNorm",
        "encoder.layer.0.output.LayerNorm",
    ] {
        add(&format!("{n}.weight"), &[8], 1.);
        add(&format!("{n}.bias"), &[8], 0.);
    }
    for n in [
        "attention.self.query",
        "attention.self.key",
        "attention.self.value",
        "attention.output.dense",
        "intermediate.dense",
        "output.dense",
    ] {
        add(&format!("encoder.layer.0.{n}.weight"), &[8, 8], 0.);
        add(&format!("encoder.layer.0.{n}.bias"), &[8], 0.);
    }
    (h, data)
}

fn pack(header: &str, data: &[u8]) -> Vec<u8> {
    let n = header.len().next_multiple_of(8);
    let mut b = (n as u64).to_le_bytes().to_vec();
    b.extend(header.as_bytes());
    b.resize(n + 8, b' ');
    b.extend(data);
    b
}
fn read(bytes: &[u8]) -> Result<Model> {
    Model::load(bytes, 5, 2, 1)
}

#[test]
fn residual_mean_and_l2() {
    let (h, data) = tiny();
    let b = pack(&h.to_string(), &data);
    let model = read(&b).unwrap();
    let (embedding, trace) = model.encode(&[1, 3, 2]).unwrap();
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0], trace[1]);
    assert_eq!(
        embedding,
        [
            -3535534, -3535534, -3535534, -3535534, 3535534, 3535534, 3535534, 3535534
        ]
    );
    assert!(model.encode(&[1, 5, 2]).is_err());
    assert!(model.encode(&[1, 2, 3, 4, 1]).is_err());
    assert!(Model::load(&b[..], 5, 3, 1).is_err());
    assert!(Model::load(&b[..], 5, 2, 2).is_err());
    assert!(Model::load(&b[..], 4, 2, 1).is_err());
    assert!(
        read(&pack(&h.to_string(), &vec![0; data.len()]))
            .unwrap()
            .encode(&[1, 2, 3])
            .is_err()
    );
}

#[test]
fn corrupt_payload_and_directory_fail_closed() {
    let (h, mut data) = tiny();
    let raw = h.to_string();
    for (name, val) in [
        ("__metadata__", json!(["pt"])),
        (
            "embeddings.word_embeddings.weight",
            json!(["F32", [5, 8], [0, 160]]),
        ),
    ] {
        let mut bad = h.clone();
        bad[name] = val;
        assert!(read(&pack(&bad.to_string(), &data)).is_err());
    }
    let duplicate = raw.replacen(
        "\"dtype\":\"F32\"",
        "\"dtype\":\"F32\",\"dtype\":\"F32\"",
        1,
    );
    assert!(read(&pack(&duplicate, &data)).is_err());
    assert!(read(&pack(&raw, &data[1..])).is_err());
    for x in [r#""__metadata__":{"format":"pt"},"#, r#""extra":{},"#] {
        assert!(read(&pack(&format!("{{{x}{}", &raw[1..]), &data)).is_err());
    }
    for (field, val) in [
        ("shape", json!([8, 5])),
        ("dtype", json!("I32")),
        ("data_offsets", json!([1, 161])),
        ("extra", json!(0)),
    ] {
        let mut bad = h.clone();
        bad["embeddings.word_embeddings.weight"][field] = val;
        assert!(read(&pack(&bad.to_string(), &data)).is_err());
    }
    data.push(0);
    assert!(read(&pack(&raw, &data)).is_err());
    data.pop();
    data[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(read(&pack(&raw, &data)).is_err());
    assert!(read(&u64::MAX.to_le_bytes()[..]).is_err());
}

#[test]
fn position_buffer_is_an_identity_or_rejected() {
    let (mut h, mut data) = tiny();
    h["embeddings.position_ids"] =
        json!({"dtype":"I64","shape":[1,4],"data_offsets":[data.len(),data.len()+32]});
    for i in 0..4u64 {
        data.extend(i.to_le_bytes());
    }
    assert!(read(&pack(&h.to_string(), &data)).is_ok());
    *data.last_mut().unwrap() = 1;
    assert!(read(&pack(&h.to_string(), &data)).is_err());
}
