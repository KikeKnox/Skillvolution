use skillvolution_eval::{
    data::Query,
    items::Item,
    variants::{TextVariant, signals, texts},
};
use skillvolution_system1::protocol::{BODY_CHARS, item_texts};

fn item(id: &str, description: &str, content: &str) -> Item {
    Item {
        id: id.into(),
        version: 1,
        kind: "skill".into(),
        builtin: false,
        description: description.into(),
        tags: vec!["docker".into(), "compose".into()],
        content: content.into(),
        content_sha256: String::new(),
    }
}

#[test]
fn the_variants_are_head_body_combinations() {
    let body = "é".repeat(BODY_CHARS + 5);
    let item = item("x", "Tune healthchecks", &body);
    let head = "Tune healthchecks\ndocker compose".to_owned();
    assert_eq!(
        texts(TextVariant::T0, &item),
        [format!("{head}\n{}", "é".repeat(BODY_CHARS))]
    );
    assert_eq!(texts(TextVariant::T1, &item), std::slice::from_ref(&head));
    assert_eq!(
        texts(TextVariant::T2, &item),
        item_texts(&item.description, &item.tags, &item.content)
    );
    assert_eq!(
        texts(TextVariant::T2, &item),
        [head.clone(), "é".repeat(BODY_CHARS)]
    );
    assert_eq!(
        texts(TextVariant::T3, &item),
        [format!("{head}\n{}", "é".repeat(1000))]
    );
}

#[test]
fn t2_signals_take_the_chunkwise_max_over_texts() {
    let items = [
        item("a", "alpha", "tokio runtime"),
        item("b", "beta", "serde json"),
    ];
    let queries = [Query {
        qid: "q".into(),
        query: "tokio".into(),
        lang: "en".into(),
    }];
    // Two chunks per query; the cosines of each text are fixed by its position.
    let fake = |_: &str, texts: &[String]| -> anyhow::Result<Vec<Vec<f32>>> {
        assert_eq!(texts.len(), 4, "two texts per item under T2");
        Ok(vec![
            vec![0.1, 0.7],
            vec![0.5, 0.2],
            vec![0.3, 0.3],
            vec![0.2, 0.4],
        ])
    };
    let signals = signals(TextVariant::T2, &items, &queries, fake).unwrap();
    assert_eq!(signals.len(), 1);
    assert_eq!(signals[0][0].chunk_cos, [0.5, 0.7]);
    assert_eq!(signals[0][1].chunk_cos, [0.3, 0.4]);
    // BM25 reads both texts of an item: "tokio" is only in a's body.
    assert!(signals[0][0].bm25 > 0.0);
    assert_eq!(signals[0][1].bm25, 0.0);
}
