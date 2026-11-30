use super::*;

fn ones(n: usize) -> Vec<f32> {
    vec![1.0; n]
}

fn unit(frames: usize) -> (Vec<f32>, Vec<f32>, Vec<f32>) {
    (ones(frames), ones(frames), vec![0.0; frames])
}

#[test]
fn mean_is_invariant_to_chunking_and_skips_missing() {
    let (frames, n) = (13, 1000);
    let data: Vec<f32> = (0..frames * n)
        .map(|k| {
            if k % 97 == 0 {
                f32::NAN
            } else {
                ((k * 31) % 1009) as f32 * 0.37
            }
        })
        .collect();
    let (w, s, o) = unit(frames);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    // All frames at once.
    let (mut s1, mut w1, mut c1) = (vec![0.0; n], vec![0.0; n], vec![0u32; n]);
    mean_accumulate(&data, p, &mut s1, &mut w1, &mut c1, frames, n);
    // Frame by frame (chunks of 1), in reverse order.
    let (mut s2, mut w2, mut c2) = (vec![0.0; n], vec![0.0; n], vec![0u32; n]);
    for f in (0..frames).rev() {
        let pf = FrameParamsRef {
            weights: &w[f..f + 1],
            scales: &s[f..f + 1],
            offsets: &o[f..f + 1],
        };
        mean_accumulate(
            &data[f * n..(f + 1) * n],
            pf,
            &mut s2,
            &mut w2,
            &mut c2,
            1,
            n,
        );
    }
    let (mut m1, mut m2) = (vec![0.0; n], vec![0.0; n]);
    mean_finalize(&s1, &w1, &mut m1);
    mean_finalize(&s2, &w2, &mut m2);
    assert_eq!(c1, c2);
    for i in 0..n {
        let exact: Vec<f64> = (0..frames)
            .map(|f| data[f * n + i])
            .filter(|x| x.is_finite())
            .map(f64::from)
            .collect();
        let e = exact.iter().sum::<f64>() / exact.len() as f64;
        assert!((f64::from(m1[i]) - e).abs() <= 1e-6 * e.abs().max(1.0));
        assert!((m1[i] - m2[i]).abs() <= 1e-6 * m1[i].abs().max(1.0));
    }
}

#[test]
fn weighted_and_normalised_mean() {
    // Two frames: values 10 and 30, weights 1 and 3, second frame scaled ×0.5 then +5 → 20.
    let data = [10.0f32, 30.0];
    let (w, s, o) = ([1.0f32, 3.0], [1.0f32, 0.5], [0.0f32, 5.0]);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut sum, mut ws, mut c) = ([0.0], [0.0], [0u32]);
    mean_accumulate(&data, p, &mut sum, &mut ws, &mut c, 2, 1);
    let mut out = [0.0f32];
    mean_finalize(&sum, &ws, &mut out);
    assert!((out[0] - (10.0 + 3.0 * 20.0) / 4.0).abs() < 1e-6);
}

#[test]
fn no_coverage_is_nan_not_zero() {
    let data = [f32::NAN, f32::INFINITY];
    let (w, s, o) = unit(2);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut sum, mut ws, mut c) = ([0.0], [0.0], [0u32]);
    mean_accumulate(&data, p, &mut sum, &mut ws, &mut c, 2, 1);
    let mut out = [0.0f32];
    mean_finalize(&sum, &ws, &mut out);
    assert!(out[0].is_nan());
    assert_eq!(c[0], 0);
    let r = sigma_clip_pixel(&data, p, 2, 1, 0, 3.0, 3.0, 10);
    assert!(r.value.is_nan() && r.kept == 0);
}

#[test]
fn constant_data_rejects_nothing() {
    let frames = 50;
    let data = vec![123.25f32; frames];
    let (w, s, o) = unit(frames);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let r = sigma_clip_pixel(&data, p, frames, 1, 0, 2.0, 2.0, 10);
    assert_eq!(
        (r.value, r.rej_low, r.rej_high, r.kept),
        (123.25, 0, 0, frames as u32)
    );
}

#[test]
fn outliers_are_rejected_on_the_right_side() {
    // 40 samples of N(100, ~1) plus a satellite trail (+5000) and a dead sample (-3000).
    let mut v: Vec<f32> = (0..40)
        .map(|k| 100.0 + ((k * 37 % 11) as f32 - 5.0) * 0.3)
        .collect();
    v.push(5100.0);
    v.push(-2900.0);
    let frames = v.len();
    let (w, s, o) = unit(frames);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let r = sigma_clip_pixel(&v, p, frames, 1, 0, 3.0, 3.0, 10);
    assert_eq!((r.rej_low, r.rej_high), (1, 1));
    assert_eq!(r.kept, 40);
    let clean: f64 = v[..40].iter().map(|&x| f64::from(x)).sum::<f64>() / 40.0;
    assert!((f64::from(r.value) - clean).abs() < 1e-4);
}

#[test]
fn band_clip_matches_per_pixel_reference() {
    let (frames, n) = (9, 777);
    let data: Vec<f32> = (0..frames * n)
        .map(|k| ((k * 7919) % 1000) as f32 + if k % 53 == 0 { 9e3 } else { 0.0 })
        .collect();
    let (w, s, o) = unit(frames);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut v, mut lo, mut hi, mut k) = (vec![0.0; n], vec![0; n], vec![0; n], vec![0; n]);
    sigma_clip(
        &data,
        p,
        ClipOutputs {
            values: &mut v,
            rej_low: &mut lo,
            rej_high: &mut hi,
            kept: &mut k,
        },
        frames,
        n,
        2.5,
        2.5,
        8,
    );
    for i in (0..n).step_by(37) {
        let r = sigma_clip_pixel(&data, p, frames, n, i, 2.5, 2.5, 8);
        assert_eq!(
            (v[i].to_bits(), lo[i], hi[i], k[i]),
            (r.value.to_bits(), r.rej_low, r.rej_high, r.kept)
        );
    }
}

#[test]
fn median_matches_a_full_sort_for_odd_and_even_counts() {
    let (frames, n) = (9, 500);
    let data: Vec<f32> = (0..frames * n)
        .map(|k| match k % 23 {
            0 => f32::NAN,
            5 => f32::INFINITY,
            _ => ((k * 7919) % 1013) as f32 - 300.0,
        })
        .collect();
    let (w, s, o) = unit(frames);
    let p = FrameParamsRef {
        weights: &w,
        scales: &s,
        offsets: &o,
    };
    let (mut v, mut k) = (vec![0.0f32; n], vec![0u32; n]);
    median(&data, p, &mut v, &mut k, frames, n);
    let mut parities = [false; 2];
    for i in 0..n {
        let mut col: Vec<f32> = (0..frames)
            .map(|f| data[f * n + i])
            .filter(|x| x.is_finite())
            .collect();
        col.sort_by(f32::total_cmp);
        assert_eq!(k[i] as usize, col.len());
        let expected = match col.len() {
            0 => f32::NAN,
            c if c % 2 == 1 => col[c / 2],
            c => ((f64::from(col[c / 2 - 1]) + f64::from(col[c / 2])) * 0.5) as f32,
        };
        parities[col.len() % 2] = true;
        assert!(
            v[i] == expected || (v[i].is_nan() && expected.is_nan()),
            "pixel {i}"
        );
    }
    assert_eq!(parities, [true, true], "fixture covers odd and even counts");
    // A pixel with no finite sample is missing, not 0.
    let (mut v, mut k) = (vec![0.0f32; 1], vec![9u32; 1]);
    median(&[f32::NAN; 3], p, &mut v, &mut k, 3, 1);
    assert!(v[0].is_nan() && k[0] == 0);
}
