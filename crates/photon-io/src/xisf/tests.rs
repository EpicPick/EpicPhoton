use super::*;

fn fixture() -> Vec<u8> {
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <xisf version="1.0" xmlns="http://www.pixinsight.com/xisf">
            <Image geometry="2:1:3" sampleFormat="UInt16" colorSpace="RGB" pixelStorage="Normal"
                   byteOrder="big" location="attachment:512:12" offset="4">
                <FITSKeyword name="EXPTIME" value="1.2D2" comment="seconds"/>
                <FITSKeyword name="IMAGETYP" value="'Light Frame'" comment=""/>
            </Image>
        </xisf>"#;
    let mut file = Vec::from(SIGNATURE.as_slice());
    file.extend((xml.len() as u32).to_le_bytes());
    file.extend([0u8; 4]);
    file.extend(xml.as_bytes());
    assert!(file.len() < 512);
    file.resize(512, 0);
    file.extend(
        [0u16, 10, 65_535, 2, 20, 32_768]
            .into_iter()
            .flat_map(u16::to_be_bytes),
    );
    file
}

#[test]
fn interleaved_xisf_keeps_channel_order_and_metadata() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("image.xisf");
    std::fs::write(&path, fixture()).expect("write XISF fixture");
    let mut r = XisfReader::open(&path).expect("read XISF");
    let info = r.frame_info(FrameId(3));
    assert_eq!(info.exposure_s, Some(120.0));
    assert_eq!(info.kind, FrameKind::Light);
    let mut values = [0.0; 2];
    r.read_band(
        &Band {
            channel: 2,
            x0: 0,
            cols: 2,
            y0: 0,
            rows: 1,
        },
        &mut values,
    )
    .expect("read the blue channel");
    assert_eq!(values, [65_531.0, 32_764.0]);
}

#[test]
fn refuses_out_of_file_xisf_attachment() {
    let dir = tempfile::tempdir().expect("fixture directory");
    let path = dir.path().join("truncated.xisf");
    let mut file = fixture();
    file.pop();
    std::fs::write(&path, file).expect("write truncated XISF fixture");
    assert!(matches!(
        XisfReader::open(&path),
        Err(PhotonError::Format { .. })
    ));
}
