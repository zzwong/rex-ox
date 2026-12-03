use super::*;
use crate::property::{SplitMix64, check, seeds};

const PREFIX: &[u8] = b"\x1b_rex1;7;";

fn append_output(expected: &mut Vec<Segment>, bytes: &[u8]) {
    match expected.last_mut() {
        Some(Segment::Output(prior)) => prior.extend_from_slice(bytes),
        _ => expected.push(Segment::Output(bytes.to_vec())),
    }
}

#[test]
fn property_scanner_partitions() {
    for seed in seeds(64) {
        let mut rng = SplitMix64(seed);
        let mut input = Vec::new();
        let mut labels = Vec::new();
        let mut transcript = Vec::new();
        for index in 0..(8 + rng.index(25)) {
            let label = rng.index(7);
            labels.push(label);
            let plain: &[u8] = match label {
                0 => b"terminal\r\n\xff",
                1 => b"\x1b_rex1;8;true\x1b\\",
                2 => b"\x1b_rex1;7;[invalid]\x1b\\",
                3 => b"\x1b[33m\x1b\x1b[0m",
                4 => {
                    let len = 1 + rng.index(PREFIX.len() - 1);
                    input.extend_from_slice(&PREFIX[..len]);
                    append_output(&mut transcript, &PREFIX[..len]);
                    b"!"
                }
                5 => b"\x1b_rex1;7;\"raw \x1b escape\"\x1b\\",
                _ => {
                    let value = json!({"record": index});
                    input.extend_from_slice(PREFIX);
                    input.extend_from_slice(value.to_string().as_bytes());
                    input.extend_from_slice(b"\x1b\\");
                    transcript.push(Segment::Rex(value));
                    continue;
                }
            };
            input.extend_from_slice(plain);
            append_output(&mut transcript, plain);
        }
        let partial = &PREFIX[..1 + rng.index(PREFIX.len() - 1)];
        input.extend_from_slice(partial);
        input.extend_from_slice(b"!settled\x1b_rex1;7;null\x1b\\tail\x1b_rex");
        append_output(&mut transcript, partial);
        append_output(&mut transcript, b"!settled");
        transcript.extend([Segment::Rex(Value::Null), Segment::Output(b"tail".to_vec())]);
        let expected = (transcript, b"\x1b_rex".to_vec());

        for bypass in [false, true] {
            let verify = |feed, actual| {
                check("scanner", seed, (&labels, &input, bypass, feed), &expected, &actual);
            };
            verify(("whole", 0), scan_in_order([input.as_slice()], bypass));
            for cut in 0..=input.len() {
                verify(("two-way", cut), scan_in_order([&input[..cut], &input[cut..]], bypass));
            }
            verify(("bytewise", 0), scan_in_order(input.chunks(1), bypass));
            for feed in 0..4 {
                let mut cuts = vec![0; 2];
                cuts.extend((0..15).map(|_| rng.index(input.len() + 1)));
                cuts.extend([input.len(); 2]);
                cuts.sort_unstable();
                let chunks = cuts.windows(2).map(|window| &input[window[0]..window[1]]);
                check(
                    "scanner",
                    seed,
                    (&labels, &input, bypass, feed, &cuts),
                    &expected,
                    &scan_in_order(chunks, bypass),
                );
            }
        }
    }
}
