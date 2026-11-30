use super::*;
use std::io::BufWriter;
use tiff::encoder::{TiffEncoder, colortype};

#[test]
fn band_reads_rgb16_across_strips() {
    let dir = tempfile::tempdir().expect("temporary fixture directory");
    let path = dir.path().join("linear.tif");
    let file = File::create(&path).expect("TIFF destination");
    let mut encoder = TiffEncoder::new(BufWriter::new(file)).expect("TIFF encoder");
    let mut image = encoder
        .new_image::<colortype::RGB16>(3, 3)
        .expect("RGB image");
    image.rows_per_strip(2).expect("two rows per strip");
    let samples: Vec<u16> = (0..27).map(|sample| 34_000 + sample).collect();
    image.write_data(&samples).expect("write fixture");
    drop(encoder);
    let mut reader = TiffReader::open(&path).expect("read RGB16 metadata");
    let band = Band {
        channel: 2,
        x0: 1,
        cols: 2,
        y0: 0,
        rows: 2,
    };
    let mut out = [0.0; 4];
    reader
        .read_band(&band, &mut out)
        .expect("read cross-strip band");
    assert_eq!(out, [34023.0, 34026.0, 34014.0, 34017.0]);
}

#[test]
fn float_bigtiff_preserves_negatives_and_missing_and_rejects_invalid_ranges() {
    let dir = tempfile::tempdir().expect("temporary fixture directory");
    let path = dir.path().join("float.tiff");
    let file = File::create(&path).expect("TIFF destination");
    let mut writer = TiffEncoder::new_big(BufWriter::new(file)).expect("BigTIFF encoder");
    writer
        .write_image::<colortype::Gray32Float>(2, 2, &[-4.25, f32::NAN, f32::INFINITY, 42.5])
        .expect("write floating-point fixture");
    drop(writer);
    let mut reader = TiffReader::open(&path).expect("read BigTIFF metadata");
    let band = Band {
        channel: 0,
        x0: 0,
        cols: 2,
        y0: 0,
        rows: 2,
    };
    let mut out = [0.0; 4];
    reader
        .read_band(&band, &mut out)
        .expect("read BigTIFF pixels");
    assert!(out[0].is_nan());
    assert_eq!(out[1], 42.5);
    assert_eq!(out[2], -4.25);
    assert!(out[3].is_nan());
    drop(reader);
    let file = File::options()
        .write(true)
        .open(&path)
        .expect("fixture for truncation");
    file.set_len(20).expect("truncate BigTIFF");
    assert!(TiffReader::open(&path).is_err());
}
