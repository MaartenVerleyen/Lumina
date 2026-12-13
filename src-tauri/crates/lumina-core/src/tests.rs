use crate::ai::parse_resilient_ai_json;
use crate::*;
use crate::face_scan::carry_over_rejections;
use image::{GrayImage, Luma};
use std::io::{Seek, SeekFrom};

// ----------------- EXIF DATE NORMALIZATION -----------------

#[test]
fn normalize_date_converts_exif_colons_and_strips_quotes() {
    assert_eq!(normalize_date_str("2023:05:12 14:03:22"), "2023-05-12 14:03:22");
    assert_eq!(normalize_date_str("\"2023:05:12 14:03:22\""), "2023-05-12 14:03:22");
}

#[test]
fn normalize_date_without_time_defaults_to_midnight() {
    assert_eq!(normalize_date_str("2023:05:12"), "2023-05-12 00:00:00");
}

#[test]
fn normalize_date_rejects_garbage() {
    assert_eq!(normalize_date_str(""), "");
    assert_eq!(normalize_date_str("not a date at all"), "");
}

#[test]
fn file_names_with_a_date_and_time() {
    let dt = |n: &str| date_from_filename(n).and_then(|d| d.1);
    assert_eq!(dt("IMG_20230615_183000.jpg").as_deref(), Some("2023-06-15 18:30:00"));
    assert_eq!(dt("PXL_20230615_183000123.jpg").as_deref(), Some("2023-06-15 18:30:00"));
    assert_eq!(dt("Screenshot_2023-06-15-18-30-00.png").as_deref(), Some("2023-06-15 18:30:00"));
    assert_eq!(dt("2023-06-15 18.30.00.jpg").as_deref(), Some("2023-06-15 18:30:00"));
    assert_eq!(dt("20230615183000.jpg").as_deref(), Some("2023-06-15 18:30:00"));
}

#[test]
fn file_names_with_only_a_date() {
    assert_eq!(date_from_filename("IMG-20230615-WA0001.jpg"), Some(("2023-06-15".into(), None)));
    assert_eq!(date_from_filename("Holiday 2023-06-15.jpg"), Some(("2023-06-15".into(), None)));
}

#[test]
fn copied_photo_without_exif_gets_its_modification_time() {
    // A copy is created now but keeps the original's modification time (2020-06-15 12:00 UTC)
    let dir = std::env::temp_dir().join(format!("lumina-date-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pasted.jpg");
    let file = std::fs::File::create(&path).unwrap();
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_592_222_400)).unwrap();
    drop(file);
    let meta = std::fs::metadata(&path).unwrap();
    let date = fallback_photo_date(&path, Some(&meta));
    // Local time: 12:00 UTC is still 15 June in every time zone between UTC-12 and UTC+11
    assert!(date.starts_with("2020-06-15 "), "{date}");
    let old = format_system_time_iso(meta.created().unwrap());
    assert!(is_old_creation_time_date(&path, &old, &meta));
    assert!(!is_old_creation_time_date(&path, &date, &meta));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn near_duplicates_need_a_close_fingerprint_and_agreeing_clip_vectors() {
    use crate::scan::{group_near_duplicates, DupCandidate};
    let unit = |angle: f32| vec![angle.cos(), angle.sin()];
    let (same_scene, also_same, other_scene) = (unit(0.0), unit(0.3), unit(1.2));
    fn item(dhash: u64, clip: Option<&Vec<f32>>) -> DupCandidate<'_> {
        DupCandidate { dhash: Some(dhash), loose: false, clip: clip.map(|v| v.as_slice()) }
    }
    let groups = group_near_duplicates(&[
        item(0xff00, Some(&same_scene)),
        // 2 bits apart and CLIP agrees (cos 0.3 = 0.955): same group
        item(0xff03, Some(&also_same)),
        // 2 bits apart, but CLIP sees another scene (cos 1.2 = 0.36): not grouped
        item(0xff0c, Some(&other_scene)),
        // Without a CLIP vector the fingerprint decides
        item(0xff30, None),
        // Fingerprint too far (16 bits)
        item(0x00ff, Some(&same_scene)),
    ]);
    assert_eq!(groups, vec![Some(1), Some(1), None, Some(1), None]);

    // Saved images (no camera) 10 bits apart: grouped only when CLIP confirms
    fn loose(dhash: u64, clip: Option<&Vec<f32>>) -> DupCandidate<'_> {
        DupCandidate { loose: true, ..item(dhash, clip) }
    }
    let confirmed = group_near_duplicates(&[loose(0, Some(&same_scene)), loose(0x3ff, Some(&also_same))]);
    assert_eq!(confirmed, vec![Some(1), Some(1)]);
    let unconfirmed = group_near_duplicates(&[loose(0, None), loose(0x3ff, None)]);
    assert_eq!(unconfirmed, vec![None, None]);
}

#[test]
fn file_names_without_a_date() {
    for name in ["DSC01234.jpg", "1698412345678.jpg", "IMG_1234.HEIC", "photo 2023.jpg", "20231399.jpg", "2023-06_15.jpg"] {
        assert_eq!(date_from_filename(name), None, "{name}");
    }
}

// ----------------- CLOCK SHIFT -----------------

#[test]
fn shift_rolls_into_leap_day() {
    assert_eq!(
        shift_exif_datetime_str("2024-02-28 23:30:00", 60).as_deref(),
        Some("2024-02-29 00:30:00")
    );
}

#[test]
fn shift_rolls_over_year_end() {
    assert_eq!(
        shift_exif_datetime_str("2023-12-31 23:00:00", 120).as_deref(),
        Some("2024-01-01 01:00:00")
    );
}

#[test]
fn shift_backwards_across_month_start() {
    assert_eq!(
        shift_exif_datetime_str("2024-03-01 00:10:00", -20).as_deref(),
        Some("2024-02-29 23:50:00")
    );
}

#[test]
fn shift_preserves_seconds_and_rejects_short_input() {
    assert_eq!(
        shift_exif_datetime_str("2023-06-15 08:00:45", 90).as_deref(),
        Some("2023-06-15 09:30:45")
    );
    assert_eq!(shift_exif_datetime_str("2023-06-15", 60), None);
}

// ----------------- AI JSON REPAIR -----------------

#[test]
fn ai_json_parses_plain_object() {
    let res = parse_resilient_ai_json(
        r#"{"caption": "A dog on grass", "objects": ["dog", "grass"], "scene": "outdoor", "is_screenshot": false, "ocr_text": ""}"#,
    )
    .unwrap();
    assert_eq!(res.caption, "A dog on grass");
    assert_eq!(res.objects, vec!["dog", "grass"]);
    assert_eq!(res.scene, "outdoor");
    assert!(!res.is_screenshot);
}

#[test]
fn ai_json_strips_think_block_and_code_fence() {
    let raw = "<think>\nreasoning\n</think>\n```json\n{\"caption\": \"A cat\", \"objects\": [\"cat\"]}\n```";
    let res = parse_resilient_ai_json(raw).unwrap();
    assert_eq!(res.caption, "A cat");
    assert_eq!(res.objects, vec!["cat"]);
}

#[test]
fn ai_json_repairs_truncated_array() {
    let res = parse_resilient_ai_json(r#"{"caption": "A dog", "objects": ["dog", "grass""#).unwrap();
    assert_eq!(res.caption, "A dog");
    assert_eq!(res.objects, vec!["dog", "grass"]);
}

#[test]
fn ai_json_repairs_truncated_string() {
    let res = parse_resilient_ai_json(r#"{"caption": "A dog on gr"#).unwrap();
    assert_eq!(res.caption, "A dog on gr");
}

#[test]
fn ai_json_accepts_alternate_keys() {
    let res = parse_resilient_ai_json(r#"{"description": "Sunset", "tags": "sky, sun; sea"}"#).unwrap();
    assert_eq!(res.caption, "Sunset");
    assert_eq!(res.objects, vec!["sky", "sun", "sea"]);
}

#[test]
fn ai_json_v2_derives_screenshot_from_scene() {
    let res = parse_resilient_ai_json(
        r#"{"caption": "A settings screen", "objects": ["phone", "menu"], "scene": "screenshot", "ocr_text": "Wi-Fi"}"#,
    )
    .unwrap();
    assert!(res.is_screenshot);
    let res = parse_resilient_ai_json(r#"{"caption": "A dog", "objects": ["dog"], "scene": "outdoor", "ocr_text": ""}"#).unwrap();
    assert!(!res.is_screenshot);
}

#[test]
fn ocr_that_repeats_the_caption_is_detected() {
    use crate::ai::ocr_repeats_caption;
    // Real outputs from the 2026-10-25 benchmark: the model "transcribed" the caption on photos without text
    let caption = "A baby in a brown patterned outfit sits in a high chair, holding a partially eaten slice of bread.";
    assert!(ocr_repeats_caption("A baby in a brown patterned outfit sits in a high chair, holding a partially eaten slice", caption));
    assert!(ocr_repeats_caption("Children observe sheep and geese in a sunny field.", "Children observe sheep and geese in a sunny field. Trees frame it."));
    // Genuine text stays
    assert!(!ocr_repeats_caption("HYUNDAI Run to progress OLIVERO 3152", "Two men pose with large letters at a Hyundai event."));
    assert!(!ocr_repeats_caption("", caption));
}

#[test]
fn ai_json_rejects_empty_result() {
    assert!(parse_resilient_ai_json("{}").is_err());
    assert!(parse_resilient_ai_json("no json here").is_err());
}

// ----------------- DHASH -----------------

fn gradient(width: u32, height: u32, f: impl Fn(u32, u32) -> u8) -> DynamicImage {
    DynamicImage::ImageLuma8(GrayImage::from_fn(width, height, |x, y| Luma([f(x, y)])))
}

#[test]
fn dhash_is_16_hex_chars_and_zero_for_flat_image() {
    let flat = gradient(64, 64, |_, _| 128);
    let h = compute_dhash(&flat);
    assert_eq!(h.len(), 16);
    assert_eq!(h, "0000000000000000");
}

#[test]
fn dhash_sets_horizontal_bits_for_left_bright_image() {
    // Brighter on the left: every horizontal comparison (left > right) is true, vertical ones are equal.
    let img = gradient(90, 90, |x, _| 255 - (x * 2) as u8);
    assert_eq!(compute_dhash(&img), "00000000ffffffff");
}

#[test]
fn dhash_is_stable_across_scale() {
    let big = gradient(400, 300, |x, y| ((x * 7 + y * 3) % 256) as u8);
    let small = big.resize_exact(200, 150, FilterType::Triangle);
    let a = u64::from_str_radix(&compute_dhash(&big), 16).unwrap();
    let b = u64::from_str_radix(&compute_dhash(&small), 16).unwrap();
    assert!((a ^ b).count_ones() <= 8, "dHash drifted too far across a 2x downscale");
}

// ----------------- IDENTICAL-COPY HASH COLLISIONS -----------------

fn collision_db(rows: &[(&str, &str)]) -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute("CREATE TABLE photos (hash TEXT PRIMARY KEY, current_path TEXT)", []).unwrap();
    for (h, p) in rows {
        conn.execute("INSERT INTO photos VALUES (?1, ?2)", params![h, p]).unwrap();
    }
    conn
}

fn temp_file(name: &str) -> String {
    let dir = std::env::temp_dir().join("lumina_collision_tests");
    fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    fs::write(&p, b"x").unwrap();
    p.to_string_lossy().to_string()
}

#[test]
fn copy_of_existing_photo_gets_its_own_hash() {
    let original = temp_file("original.jpg");
    let conn = collision_db(&[("abc", &original)]);
    let copy = r"D:\Performance Test\original.jpg".to_string();
    let salted = resolve_hash_collisions(&conn, &[("abc".into(), copy.clone(), true)]);
    assert_eq!(salted.get(&0), Some(&salt_hash_with_path("abc", &copy)));
}

#[test]
fn row_owner_keeps_its_hash() {
    let original = temp_file("owner.jpg");
    let conn = collision_db(&[("abc", &original)]);
    let salted = resolve_hash_collisions(
        &conn,
        &[("abc".into(), original.clone(), false), ("abc".into(), r"D:\copy\owner.jpg".into(), true)],
    );
    assert!(!salted.contains_key(&0), "the row owner must keep the original hash");
    assert!(salted.contains_key(&1));
}

#[test]
fn moved_file_inherits_row_when_old_path_is_gone() {
    let conn = collision_db(&[("abc", r"Z:\definitely\missing\old.jpg")]);
    let salted = resolve_hash_collisions(&conn, &[("abc".into(), r"C:\new\old.jpg".into(), true)]);
    assert!(salted.is_empty(), "a moved file keeps its hash so ratings and tags follow it");
}

#[test]
fn copies_within_one_scan_get_distinct_hashes() {
    let conn = collision_db(&[]);
    let entries = [
        ("abc".to_string(), r"C:\Photos\b\img.jpg".to_string(), true),
        ("abc".to_string(), r"C:\Photos\a\img.jpg".to_string(), true),
    ];
    let salted = resolve_hash_collisions(&conn, &entries);
    assert_eq!(salted.len(), 1);
    assert!(salted.contains_key(&0), "the lexicographically first path owns the hash");
    assert_ne!(salted[&0], "abc");
}

#[test]
fn salted_hash_is_stable_and_case_insensitive() {
    assert_eq!(salt_hash_with_path("abc", r"C:\X\a.jpg"), salt_hash_with_path("abc", r"c:\x\A.JPG"));
    assert_eq!(salt_hash_with_path("abc", r"C:\X\a.jpg").len(), 16);
}

// ----------------- XMP SIDECARS -----------------

use crate::files::{build_xmp_packet, is_lumina_owned_sidecar, xmp_gps_coordinate, XmpData};

fn sample_xmp<'a>() -> XmpData<'a> {
    XmpData {
        rating: 4,
        rejected: false,
        color_label: "red",
        caption: "Kids at \"the\" beach & <dunes>",
        captured_at: "2024-07-14 16:05:09",
        lat: Some(51.2194),
        lon: Some(-4.4025),
        subjects: vec!["beach", "Anna"],
    }
}

#[test]
fn xmp_gps_uses_degrees_decimal_minutes() {
    assert_eq!(xmp_gps_coordinate(51.2194, 'N', 'S'), "51,13.164000N");
    assert_eq!(xmp_gps_coordinate(-4.4025, 'E', 'W'), "4,24.150000W");
}

#[test]
fn xmp_packet_uses_lightroom_formats() {
    let xmp = build_xmp_packet(&sample_xmp());
    assert!(xmp.contains("xmp:Rating=\"4\""));
    assert!(xmp.contains("xmp:Label=\"Red\""));
    assert!(xmp.contains("xmp:CreateDate=\"2024-07-14T16:05:09\""));
    assert!(xmp.contains("exif:GPSLatitude=\"51,13.164000N\""));
    assert!(xmp.contains("exif:GPSLongitude=\"4,24.150000W\""));
    assert!(xmp.contains("Kids at &quot;the&quot; beach &amp; &lt;dunes&gt;"));
    assert!(xmp.contains("<rdf:li>Anna</rdf:li>"));
}

#[test]
fn xmp_rejected_photo_gets_rating_minus_one() {
    let xmp = build_xmp_packet(&XmpData { rejected: true, ..sample_xmp() });
    assert!(xmp.contains("xmp:Rating=\"-1\""));
}

#[test]
fn xmp_omits_empty_label_date_and_gps() {
    let xmp = build_xmp_packet(&XmpData { color_label: "", captured_at: "", lat: None, lon: None, ..sample_xmp() });
    assert!(!xmp.contains("xmp:Label"));
    assert!(!xmp.contains("xmp:CreateDate"));
    assert!(!xmp.contains("GPSLatitude"));
}

#[test]
fn foreign_sidecars_are_never_overwritten() {
    let dir = std::env::temp_dir().join("lumina_xmp_tests");
    fs::create_dir_all(&dir).unwrap();
    let lightroom = dir.join("lr.xmp");
    fs::write(&lightroom, "<x:xmpmeta xmp:CreatorTool=\"Adobe Photoshop Lightroom Classic 13.0\"/>").unwrap();
    let ours_old = dir.join("ours.xmp");
    fs::write(&ours_old, "<x:xmpmeta xmp:CreatorTool=\"Lumina v3.6\"/>").unwrap();
    let missing = dir.join("missing.xmp");
    let _ = fs::remove_file(&missing);

    assert!(!is_lumina_owned_sidecar(&lightroom));
    assert!(is_lumina_owned_sidecar(&ours_old), "sidecars from older Lumina versions stay updatable");
    assert!(is_lumina_owned_sidecar(&missing));
}

// ----------------- COMMIT: FILE MOVES & SIDECARS -----------------

use crate::files::{move_file, sidecars_for};

fn fresh_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join("lumina_move_tests").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn move_file_moves_content_and_removes_source() {
    let dir = fresh_dir("basic");
    let src = dir.join("a.jpg");
    fs::write(&src, b"photo bytes").unwrap();
    fs::create_dir_all(dir.join("sub")).unwrap();
    let dest = dir.join("sub").join("a.jpg");
    move_file(&src, &dest).unwrap();
    assert!(!src.exists());
    assert_eq!(fs::read(&dest).unwrap(), b"photo bytes");
}

#[test]
fn move_file_reports_missing_source() {
    let dir = fresh_dir("missing");
    assert!(move_file(&dir.join("nope.jpg"), &dir.join("x.jpg")).is_err());
}

#[test]
fn sidecars_travel_with_a_lone_photo() {
    let dir = fresh_dir("lone");
    let img = dir.join("IMG_1.CR3");
    fs::write(&img, b"raw").unwrap();
    fs::write(dir.join("IMG_1.xmp"), b"x").unwrap();
    fs::write(dir.join("IMG_1.CR3.xmp"), b"x").unwrap();
    let mut found: Vec<String> = sidecars_for(&img)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().to_string())
        .collect();
    found.sort();
    assert_eq!(found, vec!["IMG_1.CR3.xmp", "IMG_1.xmp"]);
}

#[test]
fn shared_sidecar_stays_while_pair_partner_remains() {
    let dir = fresh_dir("pair");
    let jpg = dir.join("IMG_2.JPG");
    fs::write(&jpg, b"jpg").unwrap();
    fs::write(dir.join("IMG_2.CR3"), b"raw").unwrap();
    fs::write(dir.join("IMG_2.xmp"), b"x").unwrap();
    assert!(sidecars_for(&jpg).is_empty(), "the RAW still needs IMG_2.xmp");
}

// ----------------- FACE MODEL FILE VALIDATION -----------------

#[test]
fn sha256_matches_known_vector_and_handles_missing_files() {
    use crate::face_ort::sha256_hex;
    let dir = fresh_dir("models");
    let file = dir.join("abc.bin");
    fs::write(&file, b"abc").unwrap();
    // FIPS 180-2 test vector for "abc"
    assert_eq!(
        sha256_hex(&file).as_deref(),
        Some("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    );
    assert_eq!(sha256_hex(&dir.join("missing.onnx")), None);
}

#[test]
fn embedding_blob_round_trips() {
    use crate::face_engine::{blob_to_embedding, embedding_to_blob};
    let v: Vec<f32> = (0..512).map(|i| (i as f32 * 0.37).sin()).collect();
    let blob = embedding_to_blob(&v);
    assert_eq!(blob.len(), 512 * 4);
    assert_eq!(blob_to_embedding(&blob), v);
}

// ----------------- FACE REJECTIONS SURVIVE RE-DETECTION -----------------

// Backup: a photo's values on this PC go to the server's copy without overwriting what it has, albums and
// people by name in the server's spelling, names on the faces the server finds at the same place (in a
// video, the same frame), also when it finds them only later
#[test]
fn backed_up_values_land_on_the_servers_copy() {
    let device = Connection::open_in_memory().unwrap();
    db::migrate(&device).unwrap();
    db::ensure_album_tables(&device);
    device
        .execute_batch(
            "INSERT INTO photos (hash, current_path, rating, flag, color_label, ai_caption) VALUES
                ('p1', '/pc/p1.jpg', 4, 'pick', 'red', 'A rocket on the pad'),
                ('v1', '/pc/v1.mp4', 0, NULL, NULL, ''),
                ('p2', '/pc/p2.jpg', 1, NULL, NULL, '');
             INSERT INTO photo_tags VALUES ('p1', 'sea'), ('p1', 'launch');
             INSERT INTO albums (name) VALUES ('Wedding');
             INSERT INTO album_photos (album_id, hash) VALUES (1, 'p1');
             INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding) VALUES
                ('p1_10_10', 'p1', 0.10, 0.10, 0.2, 0.2, 'Emma', '', '[]'),
                ('v1_f2_50_50', 'v1', 0.50, 0.50, 0.1, 0.1, 'Bob', '', '[]');
             INSERT INTO photo_people VALUES ('p1', 'Emma'), ('p1', 'Grandpa'), ('v1', 'Bob');",
        )
        .unwrap();
    let metas = photo_meta::collect(&device, &["p1".into(), "v1".into(), "p2".into(), "gone".into()]).unwrap();
    assert_eq!(metas.len(), 3);
    assert_eq!(metas[0].tags, vec!["launch", "sea"]);
    assert_eq!(metas[0].albums, vec!["Wedding"]);
    assert_eq!(metas[0].people, vec!["Grandpa"], "Emma comes with her face");
    assert_eq!(metas[1].faces[0].frame, Some(2));

    let mut server = Connection::open_in_memory().unwrap();
    db::migrate(&server).unwrap();
    db::ensure_album_tables(&server);
    server
        .execute_batch(
            "INSERT INTO photos (hash, current_path, rating, faces_engine) VALUES
                ('p1', '/srv/p1.jpg', 2, 'v2'), ('v1', '/srv/v1.mp4', 0, NULL);
             INSERT INTO photo_tags VALUES ('p1', 'screenshot');
             INSERT INTO albums (name) VALUES ('wedding');
             INSERT INTO people (name) VALUES ('emma');
             INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding) VALUES
                ('p1_11_10', 'p1', 0.11, 0.10, 0.2, 0.2, NULL, 'faces/p1_11_10.jpg', '[]'),
                ('p1_60_60', 'p1', 0.60, 0.60, 0.2, 0.2, 'Ann', '', '[]');",
        )
        .unwrap();
    let report = photo_meta::apply(&mut server, &metas).unwrap();
    assert_eq!(report.photos, 2);
    assert_eq!(report.missing, vec!["p2"]);
    assert_eq!((report.faces_named, report.faces_waiting), (1, 1));
    assert!(report.faces_unplaced.is_empty());

    let (rating, flag, label, caption): (i64, Option<String>, Option<String>, String) = server
        .query_row("SELECT rating, flag, color_label, ai_caption FROM photos WHERE hash = 'p1'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!(rating, 2, "the server's rating stays");
    assert_eq!((flag.as_deref(), label.as_deref(), caption.as_str()), (Some("pick"), Some("red"), "A rocket on the pad"));
    fn list_of(conn: &Connection, sql: &str) -> Vec<String> {
        let mut stmt = conn.prepare(sql).unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().map(|r| r.unwrap()).collect()
    }
    let list = |sql: &str| list_of(&server, sql);
    assert_eq!(list("SELECT tag FROM photo_tags WHERE hash = 'p1' ORDER BY tag"), vec!["launch", "screenshot", "sea"]);
    assert_eq!(list("SELECT a.name FROM album_photos ap JOIN albums a ON a.id = ap.album_id"), vec!["wedding"]);
    assert_eq!(list("SELECT person_name FROM photo_faces WHERE hash = 'p1' ORDER BY face_id"), vec!["emma", "Ann"]);
    assert_eq!(list("SELECT person_name FROM photo_people WHERE hash = 'p1' ORDER BY person_name"), vec!["Grandpa", "emma"]);
    assert_eq!(list("SELECT cover_face_thumb FROM people WHERE name = 'emma'"), vec!["faces/p1_11_10.jpg"]);

    // Nothing to place before the video's faces are found; then the name goes to the face in its frame
    assert!(photo_meta::apply_waiting_faces(&mut server).unwrap().is_empty());
    server
        .execute_batch(
            "INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding) VALUES
                ('v1_f0_50_50', 'v1', 0.50, 0.50, 0.1, 0.1, NULL, '', '[]'),
                ('v1_f2_51_50', 'v1', 0.51, 0.50, 0.1, 0.1, NULL, '', '[]');
             UPDATE photos SET faces_engine = 'v2' WHERE hash = 'v1';",
        )
        .unwrap();
    assert_eq!(photo_meta::apply_waiting_faces(&mut server).unwrap(), vec!["v1"]);
    assert_eq!(list_of(&server, "SELECT COALESCE(person_name, '-') FROM photo_faces WHERE hash = 'v1' ORDER BY face_id"), vec!["-", "Bob"]);
    assert_eq!(list_of(&server, "SELECT hash FROM backup_faces"), Vec::<String>::new());
}

// A NEF-like TIFF: IFD0 is a 160 x 120 thumbnail, the sensor image (6048 x 4024) sits in its SubIFD
#[test]
fn a_tiff_raws_size_is_its_largest_image() {
    fn ifd(entries: &[(u16, u16, u32)], next: u32) -> Vec<u8> {
        let mut b = (entries.len() as u16).to_le_bytes().to_vec();
        for &(tag, kind, value) in entries {
            b.extend(tag.to_le_bytes());
            b.extend(kind.to_le_bytes());
            b.extend(1u32.to_le_bytes());
            b.extend(value.to_le_bytes());
        }
        b.extend(next.to_le_bytes());
        b
    }
    let mut tiff = b"II".to_vec();
    tiff.extend(42u16.to_le_bytes());
    tiff.extend(8u32.to_le_bytes());
    let first = ifd(&[(0x0100, 3, 160), (0x0101, 3, 120), (0x014A, 4, 0)], 0);
    let sub_at = 8 + first.len() as u32;
    tiff.extend(ifd(&[(0x0100, 3, 160), (0x0101, 3, 120), (0x014A, 4, sub_at)], 0));
    tiff.extend(ifd(&[(0x0100, 4, 6048), (0x0101, 4, 4024)], 0));
    assert_eq!(exif_meta::tiff_largest_image(&tiff), Some((6048, 4024)));
    assert_eq!(exif_meta::tiff_largest_image(b"\xFF\xD8\xFF\xE0 not a tiff"), None);
    assert!(exif_meta::is_tiff_raw(Path::new("C:/x/Nikon Z 6.NEF")) && !exif_meta::is_tiff_raw(Path::new("a.jpg")));
}

// A CR3-like file: two tracks, a 1624 x 1080 preview and the 5472 x 3648 raw image
#[test]
fn a_cr3s_size_is_its_largest_track() {
    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut b = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        b.extend(kind);
        b.extend(payload);
        b
    }
    let track = |w: u16, h: u16| {
        let mut entry = vec![0u8; 24];
        entry.extend(w.to_be_bytes());
        entry.extend(h.to_be_bytes());
        entry.extend([0u8; 40]);
        let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend(boxed(b"CRAW", &entry));
        boxed(b"trak", &boxed(b"mdia", &boxed(b"minf", &boxed(b"stbl", &boxed(b"stsd", &stsd)))))
    };
    let mut moov = boxed(b"uuid", &[0u8; 24]);
    moov.extend(track(1624, 1080));
    moov.extend(track(5472, 3648));
    let mut file = boxed(b"ftyp", b"crx \x00\x00\x00\x01");
    file.extend(boxed(b"moov", &moov));
    file.extend(boxed(b"mdat", &[0u8; 16]));
    assert_eq!(exif_meta::cr3_largest_image(&file), Some((5472, 3648)));
    assert_eq!(exif_meta::cr3_largest_image(b"II*\x00 a tiff, not a cr3"), None);
    assert!(exif_meta::has_raw_size(Path::new("x/Canon EOS R6.CR3")));
}

// Library Health → Forget files that are gone: the rows of deleted files go with what hangs on them, people
// left on no photo go from the list, and a library whose folder is missing (a drive not connected) is left as it is
#[test]
fn files_that_are_gone_are_forgotten_with_their_values() {
    let base = std::env::temp_dir().join(format!("lumina_forget_gone_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(&library).unwrap();
    fs::write(library.join("here.jpg"), b"x").unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    let conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    db::ensure_album_tables(&conn);
    let (here, gone) = (library.join("here.jpg"), library.join("gone.jpg"));
    conn.execute(
        "INSERT INTO photos (hash, current_path) VALUES ('here', ?1), ('gone', ?2)",
        params![here.to_string_lossy(), gone.to_string_lossy()],
    )
    .unwrap();
    conn.execute_batch(
        "INSERT INTO photo_tags VALUES ('here', 'sea'), ('gone', 'sea');
         INSERT INTO people (name) VALUES ('Emma'), ('Only gone'), ('Starred gone');
         UPDATE people SET starred = 1 WHERE name = 'Starred gone';
         INSERT INTO photo_people VALUES ('here', 'Emma'), ('gone', 'Emma'), ('gone', 'Only gone'), ('gone', 'Starred gone');
         INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding)
            VALUES ('gone_1_1', 'gone', 0.1, 0.1, 0.1, 0.1, 'Only gone', '', '[]');
         INSERT INTO albums (name) VALUES ('Trip');
         INSERT INTO album_photos (album_id, hash) VALUES (1, 'gone');",
    )
    .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let stats = rt.block_on(files::get_library_health_stats(host.clone(), Some(library.to_string_lossy().to_string()))).unwrap();
    assert_eq!(stats.missing_count, 1);
    assert_eq!(stats.unused_people, 0);
    assert!(rt.block_on(files::forget_missing_files(host.clone(), base.join("Unplugged").to_string_lossy().to_string())).is_err());
    assert_eq!(rt.block_on(files::forget_missing_files(host.clone(), library.to_string_lossy().to_string())).unwrap(), 1);

    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM photos"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM photo_tags"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM photo_faces"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM album_photos"), 0);
    let mut stmt = conn.prepare("SELECT name FROM people ORDER BY name").unwrap();
    let people: Vec<String> = stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
    assert_eq!(people, vec!["Emma"], "a starred person goes too: People couldn't show them");
    drop(stmt);
    drop(rt);
    drop(conn);
    let _ = fs::remove_dir_all(&base);
}

// A folder taken off this computer's libraries: the library and Lumina's rows of its photos go, another
// library stays, and no file is touched
#[test]
fn a_forgotten_library_takes_its_rows_not_its_files() {
    let base = std::env::temp_dir().join(format!("lumina_forget_library_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (keep, gone) = (base.join("Keep"), base.join("Gone"));
    fs::create_dir_all(&keep).unwrap();
    fs::create_dir_all(&gone).unwrap();
    fs::write(gone.join("a.jpg"), b"x").unwrap();
    let mut conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    libraries::open(&conn, &keep.to_string_lossy()).unwrap();
    libraries::open(&conn, &gone.to_string_lossy()).unwrap();
    conn.execute(
        "INSERT INTO photos (hash, current_path) VALUES ('k', ?1), ('g', ?2)",
        params![keep.join("k.jpg").to_string_lossy(), gone.join("a.jpg").to_string_lossy()],
    )
    .unwrap();
    conn.execute_batch("INSERT INTO photo_tags VALUES ('k', 'sea'), ('g', 'sea'); INSERT INTO people (name) VALUES ('Ann'); INSERT INTO photo_people VALUES ('g', 'Ann');").unwrap();
    assert_eq!(files::forget_library(&mut conn, &format!("{}{}", gone.to_string_lossy(), std::path::MAIN_SEPARATOR)).unwrap(), 1);
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!((count("SELECT COUNT(*) FROM libraries"), count("SELECT COUNT(*) FROM photos"), count("SELECT COUNT(*) FROM photo_tags")), (1, 1, 1));
    assert_eq!(count("SELECT COUNT(*) FROM people"), 0, "Ann was only in the forgotten folder");
    assert!(gone.join("a.jpg").exists());
    assert!(files::forget_library(&mut conn, &base.join("Elsewhere").to_string_lossy()).is_err());
    let _ = fs::remove_dir_all(&base);
}

// Taking the last name off a face (or off a photo) leaves no empty person behind
#[test]
fn a_person_left_on_no_photo_leaves_the_list() {
    let conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    conn.execute_batch(
        "INSERT INTO photos (hash, current_path) VALUES ('p', '/p.jpg');
         INSERT INTO people (name) VALUES ('Ann'), ('Bob');
         INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding)
            VALUES ('p_1_1', 'p', 0.1, 0.1, 0.1, 0.1, 'Ann', '', '[]'), ('p_5_5', 'p', 0.5, 0.5, 0.1, 0.1, 'Bob', '', '[]');
         INSERT INTO photo_people VALUES ('p', 'Ann'), ('p', 'Bob');
         UPDATE photo_faces SET person_name = NULL WHERE face_id = 'p_1_1';",
    )
    .unwrap();
    face_engine::sync_photo_people_from_faces(&conn, "p", Some("ann"));
    let names = |conn: &Connection| -> Vec<String> {
        let mut stmt = conn.prepare("SELECT name FROM people ORDER BY name").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    assert_eq!(names(&conn), vec!["Bob"]);
    face_engine::forget_unused_person(&conn, "Bob");
    assert_eq!(names(&conn), vec!["Bob"], "Bob still has his face");
}

// All photos' suggested names: a person's mean face (normalized), from faces of the current engine only, and
// for a guest only from the photos they see
#[test]
fn a_persons_face_in_short_is_the_mean_of_their_faces() {
    let conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    let blob = |v: &[f32]| -> Vec<u8> {
        let mut full = vec![0f32; 512];
        full[..v.len()].copy_from_slice(v);
        full.iter().flat_map(|f| f.to_le_bytes()).collect()
    };
    for (id, hash, name, v, engine) in [
        ("a_1_1", "a", "Ann", vec![1.0, 0.0], face_engine::FACE_ENGINE_V2),
        ("b_1_1", "b", "Ann", vec![0.0, 1.0], face_engine::FACE_ENGINE_V2),
        ("c_1_1", "c", "Ann", vec![0.0, 0.0, 1.0], "old engine"),
        ("d_1_1", "d", "Bob", vec![1.0, 0.0], face_engine::FACE_ENGINE_V2),
    ] {
        conn.execute(
            "INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding, embedding_blob, engine)
             VALUES (?1, ?2, 0.1, 0.1, 0.1, 0.1, ?3, '', '[]', ?4, ?5)",
            params![id, hash, name, blob(&v), engine],
        )
        .unwrap();
    }
    let all = face_review::person_centroids(&conn, None).unwrap();
    assert_eq!(all.iter().map(|c| (c.name.as_str(), c.faces)).collect::<Vec<_>>(), vec![("Ann", 2), ("Bob", 1)]);
    let bytes = general_purpose::STANDARD.decode(&all[0].centroid).unwrap();
    let v: Vec<f32> = bytes.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
    assert_eq!(v.len(), 512);
    assert!((v[0] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5 && (v[1] - std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-5);
    let visible: HashSet<String> = ["d".to_string()].into();
    assert_eq!(face_review::person_centroids(&conn, Some(&visible)).unwrap().iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), vec!["Bob"]);
}

#[test]
fn bbox_iou_basics() {
    let a = (0.1, 0.1, 0.2, 0.2);
    assert!((bbox_iou(a, a) - 1.0).abs() < 1e-9);
    assert_eq!(bbox_iou(a, (0.5, 0.5, 0.2, 0.2)), 0.0);
    let half = bbox_iou(a, (0.2, 0.1, 0.2, 0.2)); // shifted by half a width
    assert!((half - 1.0 / 3.0).abs() < 1e-9);
}

fn rejections_db() -> Connection {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE face_rejections (face_id TEXT NOT NULL, person_name TEXT NOT NULL, PRIMARY KEY (face_id, person_name));
         INSERT INTO face_rejections VALUES ('h_10_10', 'Anna'), ('h_10_10', 'Ben'), ('h_70_20', 'Anna');",
    )
    .unwrap();
    conn
}

fn rejections(conn: &Connection) -> Vec<(String, String)> {
    let mut stmt = conn.prepare("SELECT face_id, person_name FROM face_rejections ORDER BY 1, 2").unwrap();
    stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().flatten().collect()
}

#[test]
fn rejections_follow_the_redetected_face() {
    let conn = rejections_db();
    let old = vec![("h_10_10".to_string(), (0.10, 0.10, 0.2, 0.2))];
    // Re-detection found the same face, slightly shifted, under a new id
    let new = vec![("h_11_10".to_string(), (0.11, 0.10, 0.2, 0.2)), ("h_60_60".to_string(), (0.6, 0.6, 0.1, 0.1))];
    carry_over_rejections(&conn, &old, &new);
    assert_eq!(
        rejections(&conn),
        vec![
            ("h_11_10".into(), "Anna".into()),
            ("h_11_10".into(), "Ben".into()),
            ("h_70_20".into(), "Anna".into())
        ]
    );
}

#[test]
fn rejections_of_vanished_faces_are_removed() {
    let conn = rejections_db();
    let old = vec![("h_70_20".to_string(), (0.70, 0.20, 0.1, 0.1))];
    carry_over_rejections(&conn, &old, &[]);
    assert!(rejections(&conn).iter().all(|(id, _)| id != "h_70_20"));
}

// ----------------- CONTENT HASH COMPATIBILITY -----------------

// The hash every existing DB row is keyed by (pre-Phase-2 implementation). hash_and_read_head must
// produce exactly the same value, or every photo would look new and lose its ratings/tags/faces.
fn legacy_fast_hash(path: &Path, file_size: u64) -> String {
    let mut file = File::open(path).unwrap();
    let mut hasher = blake3::Hasher::new();
    hasher.update(&file_size.to_le_bytes());
    let mut buffer = vec![0u8; 65536];
    let bytes_read = file.read(&mut buffer).unwrap();
    hasher.update(&buffer[..bytes_read]);
    if file_size > 65536 * 2 {
        file.seek(SeekFrom::End(-65536)).unwrap();
        let bytes_read_end = file.read(&mut buffer).unwrap();
        hasher.update(&buffer[..bytes_read_end]);
    }
    hasher.finalize().to_hex()[..16].to_string()
}

#[test]
fn new_hash_matches_legacy_hash_for_all_size_classes() {
    let dir = fresh_dir("hash_compat");
    // Below 64 KB, between 64 KB and 128 KB (no tail read), just above 128 KB, and larger than the head
    for size in [1_000usize, 100_000, 131_073, 500_000] {
        let path = dir.join(format!("f{size}.bin"));
        let bytes: Vec<u8> = (0..size).map(|i| (i * 7 % 251) as u8).collect();
        fs::write(&path, &bytes).unwrap();
        let (hash, head) = hash_and_read_head(&path, size as u64).unwrap();
        assert_eq!(hash, legacy_fast_hash(&path, size as u64), "size {size}");
        assert_eq!(head.len(), size.min(FILE_HEAD_BYTES), "head length for size {size}");
        assert_eq!(&head[..], &bytes[..head.len()]);
    }
}

// Manual: parsing EXIF/dimensions from the head buffer must give the same result as reading the file.
// PowerShell: $env:LUMINA_DIAG_DIR="D:\Performance Test"; cargo test --release --lib head_exif_matches_file_exif -- --ignored --nocapture
#[test]
#[ignore]
fn head_exif_matches_file_exif() {
    let Ok(dir) = std::env::var("LUMINA_DIAG_DIR") else {
        eprintln!("Set LUMINA_DIAG_DIR");
        return;
    };
    let files: Vec<PathBuf> = WalkDir::new(&dir).into_iter().flatten().map(|e| e.into_path()).filter(|p| p.is_file()).collect();
    let describe = |x: &FullExifPass| {
        format!(
            "{}x{} | {} | {} | {} | {:?},{:?} | {:?} {:?} {:?} {:?} {:?}",
            x.width, x.height, x.captured_at, x.camera_model, x.location, x.lat, x.lon,
            x.focal_length, x.aperture, x.shutter_speed, x.iso, x.lens_model
        )
    };
    let mismatches: Vec<(PathBuf, String, String)> = files
        .par_iter()
        .filter_map(|p| {
            let size = fs::metadata(p).ok()?.len();
            let (_, head) = hash_and_read_head(p, size).ok()?;
            let from_head = describe(&extract_all_exif_with_head(p, Some(&head)));
            let from_file = describe(&extract_all_exif_single_pass(p));
            (from_head != from_file).then(|| (p.clone(), from_head, from_file))
        })
        .collect();
    eprintln!("checked {} files, {} mismatches", files.len(), mismatches.len());
    for (p, a, b) in mismatches.iter().take(20) {
        eprintln!("  {}\n    head: {a}\n    file: {b}", p.display());
    }
    assert!(mismatches.is_empty());
}

// Manual benchmark of the thumbnail decoders on real files (run twice: the 1st run warms the OS file cache).
// PowerShell: $env:LUMINA_DIAG_DIR="D:\Performance Test"; $env:LUMINA_DIAG_OUT="<folder>";
//             cargo test --release --lib bench_thumbnail_decoders -- --ignored --nocapture
#[test]
#[ignore]
fn bench_thumbnail_decoders() {
    let Ok(dir) = std::env::var("LUMINA_DIAG_DIR") else {
        eprintln!("Set LUMINA_DIAG_DIR");
        return;
    };
    let out_dir = std::env::var("LUMINA_DIAG_OUT").ok().map(PathBuf::from);
    let files: Vec<PathBuf> = WalkDir::new(&dir).into_iter().flatten().map(|e| e.into_path()).filter(|p| p.is_file()).collect();
    let ext_of = |p: &Path| p.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    // The largest JPEGs (camera originals) are where decoding time actually goes
    let mut jpegs: Vec<&PathBuf> = files.iter().filter(|p| is_jpeg_ext(&ext_of(p))).collect();
    jpegs.sort_by_key(|p| std::cmp::Reverse(fs::metadata(p).map(|m| m.len()).unwrap_or(0)));
    jpegs.truncate(100);
    let heics: Vec<&PathBuf> = files.iter().filter(|p| ext_of(p) == "heic").collect();

    // JPEG: full decode (current path) vs DCT-scaled decode, single thread for a clean per-file number
    let mut full_ms = 0u128;
    let mut scaled_ms = 0u128;
    let mut scaled_fail = 0;
    for p in &jpegs {
        let bytes = fs::read(p).unwrap();
        let t = Instant::now();
        let full = image::load_from_memory(&bytes).ok().map(|i| i.thumbnail(360, 360));
        full_ms += t.elapsed().as_millis();
        let t = Instant::now();
        let scaled = decode_jpeg_scaled(&bytes, 360).map(|i| i.thumbnail(360, 360));
        scaled_ms += t.elapsed().as_millis();
        if scaled.is_none() {
            scaled_fail += 1;
            let mut d = jpeg_decoder::Decoder::new(Cursor::new(&bytes));
            let reason = match d.read_info() {
                Err(e) => format!("read_info: {e}"),
                Ok(()) => match d.scale(360, 360) {
                    Err(e) => format!("scale: {e}"),
                    Ok(_) => match d.decode() {
                        Err(e) => format!("decode: {e}"),
                        Ok(_) => format!("pixel format {:?}", d.info().map(|i| i.pixel_format)),
                    },
                },
            };
            eprintln!("  scaled decode failed: {} (full decode ok: {}) -> {reason}", p.display(), full.is_some());
        }
    }
    eprintln!(
        "JPEG x{}: full decode+thumb {:.1} ms/file, scaled decode+thumb {:.1} ms/file, scaled failures {}",
        jpegs.len(),
        full_ms as f64 / jpegs.len().max(1) as f64,
        scaled_ms as f64 / jpegs.len().max(1) as f64,
        scaled_fail
    );

    // HEIC through in-process WIC
    eprintln!("WIC factory available: {}", wic_available());
    let mut thumb_ms = 0u128;
    let mut prev_ms = 0u128;
    let mut heic_fail = 0;
    for (i, p) in heics.iter().enumerate() {
        let t = Instant::now();
        let thumb = wic_decode(p, 360, true);
        thumb_ms += t.elapsed().as_millis();
        let t = Instant::now();
        let preview = wic_decode(p, 1920, false);
        prev_ms += t.elapsed().as_millis();
        match (&thumb, &preview) {
            (Some(th), Some(pv)) => {
                if i < 3 {
                    eprintln!("  {} thumb {:?} preview {:?}", p.display(), th.dimensions(), pv.dimensions());
                    if let Some(out) = &out_dir {
                        let _ = th.to_rgb8().save(out.join(format!("heic_thumb_{i}.jpg")));
                        let _ = pv.thumbnail(800, 800).to_rgb8().save(out.join(format!("heic_preview_{i}.jpg")));
                    }
                }
            }
            _ => heic_fail += 1,
        }
    }
    eprintln!(
        "HEIC x{} via WIC: thumb {:.1} ms/file, 1920 preview {:.1} ms/file, failures {}",
        heics.len(),
        thumb_ms as f64 / heics.len().max(1) as f64,
        prev_ms as f64 / heics.len().max(1) as f64,
        heic_fail
    );
}

// Manual end-to-end benchmark of the thumbnail pipeline (readers + decoders), regenerating every thumbnail.
// PowerShell: $env:LUMINA_DIAG_DIR="D:\Performance Test"; $env:LUMINA_DIAG_OUT="<scratch folder>";
//             cargo test --release --lib bench_thumbnail_pipeline -- --ignored --nocapture
#[test]
#[ignore]
fn bench_thumbnail_pipeline() {
    let (Ok(dir), Ok(out)) = (std::env::var("LUMINA_DIAG_DIR"), std::env::var("LUMINA_DIAG_OUT")) else {
        eprintln!("Set LUMINA_DIAG_DIR and LUMINA_DIAG_OUT");
        return;
    };
    let thumbs_dir = PathBuf::from(out).join("thumbs_bench");
    let exts = ["jpg", "jpeg", "png", "heic", "heif", "cr2", "cr3", "nef", "arw", "dng"];
    let items: Vec<PhotoItem> = WalkDir::new(&dir)
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| p.extension().map(|e| exts.contains(&e.to_string_lossy().to_lowercase().as_str())).unwrap_or(false))
        .enumerate()
        .map(|(i, p)| {
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            let ext = p.extension().unwrap().to_string_lossy().to_lowercase();
            let thumb = thumbs_dir.join(format!("{i}.jpg")).to_string_lossy().to_string();
            // Mirror scan_folder: RAW/HEIC show their thumb and keep the original in pair_raw_path
            let (path, pair) = if is_raw_or_heic_ext(&ext) {
                (thumb.clone(), Some(p.to_string_lossy().to_string()))
            } else {
                (p.to_string_lossy().to_string(), None)
            };
            PhotoItem { hash: i.to_string(), name, path, pair_raw_path: pair, thumb_path: thumb, ..Default::default() }
        })
        .collect();

    for io_threads in [2usize, 16] {
        let _ = fs::remove_dir_all(&thumbs_dir);
        fs::create_dir_all(&thumbs_dir).unwrap();
        let started = Instant::now();
        let (mut ok, mut failed, mut damaged) = (0, 0, 0);
        let (_, heic) = run_decode_pipeline(&items, io_threads, true, &HashSet::new(), || false, |e| {
            if let PipelineEvent::Item(item) = e {
                if item.thumb_ok { ok += 1 } else { failed += 1 }
                if item.damaged { damaged += 1 }
            }
        });
        let ms = started.elapsed().as_millis();
        eprintln!(
            "{} files with {io_threads} readers + {} decoders: {ms} ms ({:.1}/s) · ok {ok} · failed {failed} · damaged {damaged} · HEIC {heic}",
            items.len(),
            BG_POOL.current_num_threads(),
            items.len() as f64 * 1000.0 / ms.max(1) as f64
        );
    }
}

// Manual: exports AI-input JPEGs (384/640/896 px, q90) of a sample of photos for the Ollama benchmark script
// PowerShell: $env:LUMINA_DIAG_DIR="D:\Performance Test"; $env:LUMINA_DIAG_OUT="<folder>";
//             cargo test --release --lib export_ai_samples -- --ignored --nocapture
#[test]
#[ignore]
fn export_ai_samples() {
    let (Ok(dir), Ok(out)) = (std::env::var("LUMINA_DIAG_DIR"), std::env::var("LUMINA_DIAG_OUT")) else {
        eprintln!("Set LUMINA_DIAG_DIR and LUMINA_DIAG_OUT");
        return;
    };
    let out = PathBuf::from(out).join("ai_samples");
    fs::create_dir_all(&out).unwrap();
    let mut files: Vec<PathBuf> = WalkDir::new(&dir)
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| p.extension().map(|e| matches!(e.to_string_lossy().to_lowercase().as_str(), "jpg" | "heic")).unwrap_or(false))
        .collect();
    files.sort();
    // Every 70th file: a spread of camera photos, phone photos, HEIC and messaging images
    let sample: Vec<&PathBuf> = files.iter().step_by(70).take(24).collect();
    for (i, p) in sample.iter().enumerate() {
        let Ok(img) = open_and_orient_image(p) else { continue };
        for edge in [384u32, 640, 896, 1280, 1600] {
            let small = img.thumbnail(edge, edge).to_rgb8();
            let mut buf = Cursor::new(Vec::new());
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 90).encode_image(&small).unwrap();
            fs::write(out.join(format!("{i:02}_{edge}.jpg")), buf.into_inner()).unwrap();
        }
    }
    eprintln!("exported {} samples to {}", sample.len(), out.display());
}

#[test]
#[ignore]
fn diagnose_drive_types() {
    for drive in ["C:\\", "D:\\", "E:\\"] {
        let p = Path::new(drive);
        if p.exists() {
            eprintln!("{drive} seek penalty: {:?} -> index readers {:?}", drive_has_seek_penalty(p), index_io_threads(p));
        }
    }
}

// ----------------- THUMBNAIL DECODE DIAGNOSTIC (manual) -----------------
// Runs the real thumbnail decoder over a folder and lists every failure with its error.
// PowerShell: $env:LUMINA_DIAG_DIR="D:\Performance Test"; cargo test --lib diagnose_thumbnail_failures -- --ignored --nocapture

#[test]
#[ignore]
fn diagnose_thumbnail_failures() {
    let Ok(dir) = std::env::var("LUMINA_DIAG_DIR") else {
        eprintln!("Set LUMINA_DIAG_DIR to the folder to diagnose");
        return;
    };
    let exts = ["jpg", "jpeg", "png", "webp", "bmp", "gif", "tiff", "cr2", "cr3", "nef", "arw", "dng", "orf", "rw2", "pef", "raf"];
    let files: Vec<PathBuf> = WalkDir::new(&dir)
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension()
                .map(|e| exts.contains(&e.to_string_lossy().to_lowercase().as_str()))
                .unwrap_or(false)
        })
        .collect();
    let results: Vec<(PathBuf, Result<bool, String>)> = files
        .par_iter()
        .map(|p| (p.clone(), open_and_orient_image_for_thumb(p).map(|(_, recovered)| recovered)))
        .collect();
    let recovered: Vec<&PathBuf> = results.iter().filter(|(_, r)| matches!(r, Ok(true))).map(|(p, _)| p).collect();
    let failed: Vec<(&PathBuf, &String)> = results.iter().filter_map(|(p, r)| r.as_ref().err().map(|e| (p, e))).collect();
    eprintln!(
        "checked {} files (HEIC excluded): {} recovered from damaged data, {} unreadable",
        files.len(),
        recovered.len(),
        failed.len()
    );
    for p in &recovered {
        eprintln!("  recovered  {}", p.display());
    }
    for (p, e) in &failed {
        eprintln!("  FAILED     {}  ->  {}", p.display(), e);
    }
}

// ----------------- FOLDER SCOPE -----------------

fn paths_in_scope<R: AsRef<str>, P: AsRef<str>>(root: Option<R>, paths: &[P]) -> Vec<String> {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute("CREATE TABLE photos (current_path TEXT)", []).unwrap();
    for p in paths {
        conn.execute("INSERT INTO photos VALUES (?1)", params![p.as_ref()]).unwrap();
    }
    let mut stmt = conn
        .prepare("SELECT current_path FROM photos WHERE current_path LIKE ?1 ESCAPE '!' ORDER BY current_path")
        .unwrap();
    stmt.query_map(params![make_folder_prefix(root.as_ref().map(|r| r.as_ref()))], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect()
}

// The folder-scope tests are written with Windows paths; elsewhere "C:\Photos\a.jpg" becomes "/C/Photos/a.jpg"
// so that make_folder_prefix's platform separator applies.
fn os_path(windows_path: &str) -> String {
    if cfg!(windows) {
        return windows_path.to_string();
    }
    let p = windows_path.replace('\\', "/");
    match p.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => format!("/{drive}{rest}"),
        _ => p,
    }
}

#[test]
fn folder_scope_excludes_sibling_folders() {
    let found = paths_in_scope(
        Some(os_path(r"C:\Photos")),
        &[os_path(r"C:\Photos\a.jpg"), os_path(r"C:\Photos\sub\b.jpg"), os_path(r"C:\Photos2\c.jpg"), os_path(r"C:\PhotosOld\d.jpg")],
    );
    assert_eq!(found, vec![os_path(r"C:\Photos\a.jpg"), os_path(r"C:\Photos\sub\b.jpg")]);
}

#[test]
fn folder_scope_treats_wildcards_in_names_literally() {
    let found = paths_in_scope(
        Some(os_path(r"D:\100%_Trip!")),
        &[os_path(r"D:\100%_Trip!\a.jpg"), os_path(r"D:\100X-Trip!\b.jpg"), os_path(r"D:\100%xTrip!\c.jpg")],
    );
    assert_eq!(found, vec![os_path(r"D:\100%_Trip!\a.jpg")]);
}

#[test]
fn folder_scope_handles_trailing_separator_and_drive_root() {
    assert_eq!(paths_in_scope(Some(os_path(r"C:\Photos\")), &[os_path(r"C:\Photos\a.jpg")]), vec![os_path(r"C:\Photos\a.jpg")]);
    assert_eq!(paths_in_scope(Some(os_path(r"D:\")), &[os_path(r"D:\a.jpg"), os_path(r"E:\b.jpg")]), vec![os_path(r"D:\a.jpg")]);
}

#[test]
fn folder_scope_is_case_insensitive_like_windows() {
    assert_eq!(paths_in_scope(Some(os_path(r"c:\photos")), &[os_path(r"C:\Photos\a.jpg")]), vec![os_path(r"C:\Photos\a.jpg")]);
}

#[test]
fn folder_scope_without_root_matches_everything() {
    assert_eq!(make_folder_prefix(None), "%");
    assert_eq!(make_folder_prefix(Some("  ")), "%");
    assert_eq!(paths_in_scope(None::<&str>, &[r"C:\a.jpg", r"D:\b.jpg"]).len(), 2);
}

// ----------------- FACE ALIGNMENT (engine v2) -----------------

#[test]
fn similarity_transform_recovers_a_known_transform() {
    use crate::face_ort::similarity_transform;
    let src = [(10.0, 20.0), (50.0, 18.0), (30.0, 40.0), (14.0, 60.0), (48.0, 62.0)];
    // Known transform: scale 1.5, rotation 20 degrees, translation (7, -3)
    let (s, r) = (1.5f32, 20f32.to_radians());
    let (a, b) = (s * r.cos(), s * r.sin());
    let dst = src.map(|(x, y)| (a * x - b * y + 7.0, b * x + a * y - 3.0));
    let (fa, fb, tx, ty) = similarity_transform(&src, &dst);
    assert!((fa - a).abs() < 1e-4 && (fb - b).abs() < 1e-4, "rotation/scale: {fa} {fb}");
    assert!((tx - 7.0).abs() < 1e-3 && (ty + 3.0).abs() < 1e-3, "translation: {tx} {ty}");
}

#[test]
fn align_face_maps_landmarks_onto_the_arcface_template() {
    use crate::face_ort::align_face;
    // A synthetic image with a bright dot at each "landmark"; after alignment each dot must land on the template
    let mut img = image::RgbImage::new(400, 300);
    let landmarks = [(150.0f32, 120.0), (230.0, 116.0), (190.0, 165.0), (158.0, 210.0), (226.0, 207.0)];
    for (x, y) in landmarks {
        for dy in -2i32..=2 {
            for dx in -2i32..=2 {
                img.put_pixel((x as i32 + dx) as u32, (y as i32 + dy) as u32, image::Rgb([255, 255, 255]));
            }
        }
    }
    let aligned = align_face(&img, &landmarks);
    let template = [(38.2946f32, 51.6963f32), (73.5318, 51.5014), (56.0252, 71.7366), (41.5493, 92.3655), (70.7299, 92.2041)];
    // Landmarks were chosen close to (but not exactly) a similarity of the template: allow a few pixels
    for (tx, ty) in template {
        let found = (-3i32..=3).any(|dy| {
            (-3i32..=3).any(|dx| aligned.get_pixel((tx as i32 + dx) as u32, (ty as i32 + dy) as u32)[0] > 100)
        });
        assert!(found, "no landmark near template point ({tx}, {ty})");
    }
}

#[test]
fn album_names_are_unique_ignoring_case_and_members_are_not_duplicated() {
    let conn = Connection::open_in_memory().unwrap();
    db::ensure_album_tables(&conn);
    conn.execute("INSERT INTO albums (name) VALUES ('Holiday')", []).unwrap();
    assert!(conn.execute("INSERT INTO albums (name) VALUES ('holiday')", []).is_err());
    let id = conn.last_insert_rowid();
    let insert = "INSERT OR IGNORE INTO album_photos (album_id, hash) VALUES (?1, ?2)";
    assert_eq!(conn.execute(insert, params![id, "h1"]).unwrap(), 1);
    assert_eq!(conn.execute(insert, params![id, "h1"]).unwrap(), 0);
    let count: i64 = conn.query_row("SELECT COUNT(*) FROM album_photos", [], |r| r.get(0)).unwrap();
    assert_eq!(count, 1);
}

#[test]
fn renaming_a_person_onto_an_existing_name_merges_them() {
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE people (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT UNIQUE NOT NULL, cover_face_thumb TEXT DEFAULT '', hidden INTEGER DEFAULT 0, starred INTEGER DEFAULT 0);
         CREATE TABLE photo_people (hash TEXT, person_name TEXT, PRIMARY KEY (hash, person_name));
         CREATE TABLE photo_faces (face_id TEXT PRIMARY KEY, hash TEXT, person_name TEXT);
         CREATE TABLE face_rejections (face_id TEXT NOT NULL, person_name TEXT NOT NULL, PRIMARY KEY (face_id, person_name));
         INSERT INTO people (name, cover_face_thumb, starred) VALUES ('anna', 'a.jpg', 1), ('Anna Smith', '', 0);
         INSERT INTO photo_people VALUES ('h1', 'anna'), ('h2', 'anna'), ('h2', 'Anna Smith');
         INSERT INTO photo_faces VALUES ('f1', 'h1', 'anna'), ('f2', 'h2', 'Anna Smith');
         INSERT INTO face_rejections VALUES ('f9', 'anna');",
    )
    .unwrap();

    people::rename_person_in_db(&mut conn, "anna", "Anna Smith").unwrap();

    let people: Vec<(String, String)> = conn
        .prepare("SELECT name, cover_face_thumb FROM people")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .flatten()
        .collect();
    assert_eq!(people, vec![("Anna Smith".to_string(), "a.jpg".to_string())]);
    let tagged: i64 = conn.query_row("SELECT COUNT(*) FROM photo_people WHERE person_name = 'Anna Smith'", [], |r| r.get(0)).unwrap();
    assert_eq!(tagged, 2);
    let leftovers: i64 = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM photo_people WHERE person_name = 'anna')
                  + (SELECT COUNT(*) FROM photo_faces WHERE person_name = 'anna')
                  + (SELECT COUNT(*) FROM face_rejections WHERE person_name = 'anna')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(leftovers, 0);
    // The star of the merged-away person carries over
    let starred: i64 = conn.query_row("SELECT starred FROM people", [], |r| r.get(0)).unwrap();
    assert_eq!(starred, 1);

    // A capitalisation-only rename is a rename, not a merge
    people::rename_person_in_db(&mut conn, "Anna Smith", "ANNA SMITH").unwrap();
    let name: String = conn.query_row("SELECT name FROM people", [], |r| r.get(0)).unwrap();
    assert_eq!(name, "ANNA SMITH");
}

#[test]
fn an_edited_file_keeps_its_tags_people_faces_and_albums() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE photos (hash TEXT PRIMARY KEY, current_path TEXT);
         CREATE TABLE photo_tags (hash TEXT, tag TEXT, PRIMARY KEY (hash, tag));
         CREATE TABLE photo_people (hash TEXT, person_name TEXT, PRIMARY KEY (hash, person_name));
         CREATE TABLE photo_faces (face_id TEXT PRIMARY KEY, hash TEXT, person_name TEXT);
         CREATE TABLE album_photos (album_id INTEGER, hash TEXT, PRIMARY KEY (album_id, hash));
         CREATE TABLE photo_clip (hash TEXT PRIMARY KEY, embedding BLOB, model TEXT);
         INSERT INTO photos VALUES ('old', '/lib/a.jpg'), ('new', '/lib/a.jpg'), ('other', '/lib/b.jpg');
         INSERT INTO photo_tags VALUES ('old', 'beach'), ('old', 'sunset'), ('new', 'sunset');
         INSERT INTO photo_people VALUES ('old', 'Anna');
         INSERT INTO photo_faces VALUES ('f1', 'old', 'Anna');
         INSERT INTO album_photos VALUES (1, 'old');
         INSERT INTO photo_clip VALUES ('old', x'00', 'clip');",
    )
    .unwrap();

    assert_eq!(scan::paths_claimed_twice(&conn, "/lib/%"), vec!["/lib/a.jpg".to_string()]);
    scan::retire_replaced_row(&conn, "old", "new").unwrap();

    let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT COUNT(*) FROM photos WHERE current_path = '/lib/a.jpg'"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM photo_tags WHERE hash = 'new'"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM photo_people WHERE hash = 'new'"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM photo_faces WHERE hash = 'new'"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM album_photos WHERE hash = 'new'"), 1);
    assert_eq!(
        count("SELECT (SELECT COUNT(*) FROM photo_tags WHERE hash = 'old') + (SELECT COUNT(*) FROM photo_clip)"),
        0
    );
    assert!(scan::paths_claimed_twice(&conn, "/lib/%").is_empty());
}

#[test]
fn import_dates_folders_and_names() {
    use crate::import::*;
    assert_eq!(day_of("2024:06:15 18:30:00").as_deref(), Some("2024-06-15"));
    assert_eq!(day_of("2024-06-15").as_deref(), Some("2024-06-15"));
    assert_eq!(day_of("0000:00:00 00:00:00"), None);
    assert_eq!(day_of(""), None);
    assert_eq!(day_from_unix(0), "1970-01-01");
    assert_eq!(day_from_unix(1_718_476_200), "2024-06-15");
    assert_eq!(day_from_unix(951_782_400), "2000-02-29");

    let p = |pattern: &str, day: Option<&str>| date_folder(pattern, day).to_string_lossy().replace(std::path::MAIN_SEPARATOR, "/");
    assert_eq!(p("year-month", Some("2024-06-15")), "2024/2024-06");
    assert_eq!(p("year-month-day", Some("2024-06-15")), "2024/2024-06-15");
    assert_eq!(p("flat", Some("2024-06-15")), "");
    assert_eq!(p("year-month", None), "Unknown date");

    assert_eq!(with_suffix("IMG_1.CR3", "_2"), "IMG_1_2.CR3");
    assert_eq!(with_suffix("README", "_2"), "README_2");
    // The pair moves to _3 together when either name is taken under _2
    let taken = ["IMG_1.CR3", "IMG_1_2.JPG"];
    let names = vec!["IMG_1.CR3".to_string(), "IMG_1.JPG".to_string()];
    let suffix = free_suffix(Path::new(""), &names, |path| taken.iter().any(|t| Path::new(t) == path));
    assert_eq!(suffix, "_3");

    assert_eq!(file_kind(Path::new("a/IMG_1.CR3")), Some(FileKind::Photo));
    assert_eq!(file_kind(Path::new("a/clip.MOV")), Some(FileKind::Video));
    assert_eq!(file_kind(Path::new("a/IMG_1.xmp")), Some(FileKind::Sidecar));
    assert_eq!(file_kind(Path::new("a/notes.txt")), None);
    assert!(crate::watch::is_library_photo(Path::new("C:/Photos/a.heic")));
    assert!(!crate::watch::is_library_photo(Path::new("C:/Photos/a.jpg.part")));
}

#[test]
fn import_groups_pairs_and_finds_duplicates() {
    let card = std::env::temp_dir().join("lumina_import_tests").join("DCIM");
    let _ = fs::remove_dir_all(card.parent().unwrap());
    fs::create_dir_all(card.join("100CANON")).unwrap();
    fs::create_dir_all(card.join("101CANON")).unwrap();
    let write = |rel: &str, bytes: &[u8]| fs::write(card.join(rel), bytes).unwrap();
    write("100CANON/IMG_1.CR3", b"raw one");
    write("100CANON/IMG_1.JPG", b"jpeg one");
    write("100CANON/IMG_1.xmp", b"<x/>");
    write("100CANON/IMG_2.JPG", b"jpeg two");
    write("101CANON/IMG_2.JPG", b"jpeg two"); // the same photo twice on the card
    write("100CANON/orphan.xmp", b"<x/>"); // a sidecar without a photo stays behind

    let conn = Connection::open_in_memory().unwrap();
    conn.execute("CREATE TABLE photos (hash TEXT PRIMARY KEY, current_path TEXT)", []).unwrap();
    let groups = crate::import::plan_summary(&conn, card.parent().unwrap());
    let names: Vec<Vec<&str>> = groups.iter().map(|(_, files)| files.iter().map(|(n, _)| n.as_str()).collect()).collect();
    assert_eq!(names, vec![vec!["IMG_1.CR3", "IMG_1.JPG", "IMG_1.xmp"], vec!["IMG_2.JPG"], vec!["IMG_2.JPG"]]);
    assert!(groups.iter().all(|(day, _)| day.is_some()), "file dates stand in when there is no EXIF date");
    assert!(!groups[1].1[0].1 && groups[2].1[0].1, "the second copy is a duplicate");

    // A photo already in the library (and still on disk) is a duplicate too
    let (hash, _) = hash_and_read_head(&card.join("100CANON/IMG_1.JPG"), 8).unwrap();
    let in_library = card.join("100CANON/IMG_1.JPG").to_string_lossy().into_owned();
    conn.execute("INSERT INTO photos VALUES (?1, ?2)", params![hash, in_library]).unwrap();
    let groups = crate::import::plan_summary(&conn, card.parent().unwrap());
    assert!(groups[0].1[1].1, "IMG_1.JPG is already in the library");
    assert!(!groups[0].1[0].1, "its RAW is not");
    let _ = fs::remove_dir_all(card.parent().unwrap());
}

// Closed-eye and face-focus calibration (manual), through the app's own face pipeline (FaceModels::analyze).
// Folders: open eyes, closed eyes (only each photo's largest face counts there: others may be looking on),
// and optionally sharp and blurred copies of the same photos for face focus.
// PowerShell: $env:LUMINA_EYES_OPEN="..."; $env:LUMINA_EYES_CLOSED="..."; [$env:LUMINA_SHARP="..."; $env:LUMINA_SOFT="..."]
//             cargo test --lib eye_calibration -- --ignored --nocapture
#[test]
#[ignore]
fn eye_calibration() {
    let models_dir = std::env::var("LUMINA_MODELS")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(std::env::var("LOCALAPPDATA").unwrap()).join(host::APP_IDENTIFIER).join("models"));
    let models = FaceModels::load(&models_dir).expect("face models");
    assert!(models.can_judge_eyes(), "the closed-eye check needs the smart search models");
    let faces_in = |dir: &str, largest_only: bool| -> Vec<FaceQuality> {
        let mut out = Vec::new();
        for path in WalkDir::new(dir).into_iter().flatten().map(|e| e.into_path()) {
            if !path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("jpg")) {
                continue;
            }
            let Ok(img) = open_and_orient_image(&path) else { continue };
            let Ok(mut faces) = models.analyze(&img) else { continue };
            faces.retain(|f| (f.detection.bbox.2 * img.width() as f64).max(f.detection.bbox.3 * img.height() as f64) >= 60.0);
            if largest_only {
                faces.sort_by(|a, b| (b.detection.bbox.2 * b.detection.bbox.3).partial_cmp(&(a.detection.bbox.2 * a.detection.bbox.3)).unwrap());
                faces.truncate(1);
            }
            out.extend(faces.into_iter().map(|f| f.quality));
        }
        out
    };
    let report = |name: &str, good: Vec<f32>, bad: Vec<f32>| {
        let auc = good.iter().map(|g| bad.iter().map(|b| if g > b { 1.0 } else if g == b { 0.5 } else { 0.0 }).sum::<f64>()).sum::<f64>()
            / (good.len() * bad.len()).max(1) as f64;
        let q = |v: &[f32], p: f64| {
            let mut v = v.to_vec();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            v.get(((v.len() as f64 - 1.0) * p).round() as usize).copied().unwrap_or(f32::NAN)
        };
        println!("{name}: AUC {auc:.3}");
        for (label, v) in [("good", &good), ("bad", &bad)] {
            println!(
                "  {label} n={} p05 {:.4} p25 {:.4} median {:.4} p75 {:.4} p95 {:.4}",
                v.len(),
                q(v, 0.05),
                q(v, 0.25),
                q(v, 0.5),
                q(v, 0.75),
                q(v, 0.95)
            );
        }
    };
    if let (Ok(open), Ok(closed)) = (std::env::var("LUMINA_EYES_OPEN"), std::env::var("LUMINA_EYES_CLOSED")) {
        let o: Vec<f32> = faces_in(&open, false).iter().filter_map(|q| q.eyes_open).collect();
        let c: Vec<f32> = faces_in(&closed, true).iter().filter_map(|q| q.eyes_open).collect();
        for t in [-0.009f32, -0.011, -0.013, -0.015] {
            println!(
                "eyes threshold {t}: {:.1}% of open faces flagged, {:.1}% of closed faces caught",
                o.iter().filter(|v| **v < t).count() as f64 * 100.0 / o.len().max(1) as f64,
                c.iter().filter(|v| **v < t).count() as f64 * 100.0 / c.len().max(1) as f64
            );
        }
        report("eyes open score", o, c);
    }
    if let (Ok(sharp), Ok(soft)) = (std::env::var("LUMINA_SHARP"), std::env::var("LUMINA_SOFT")) {
        let s: Vec<f32> = faces_in(&sharp, false).iter().filter_map(|q| q.sharpness).collect();
        let b: Vec<f32> = faces_in(&soft, false).iter().filter_map(|q| q.sharpness).collect();
        for t in [20.0f32, 40.0, 60.0, 80.0, 120.0] {
            println!(
                "focus threshold {t}: {:.1}% of sharp faces flagged, {:.1}% of soft faces caught",
                s.iter().filter(|v| **v < t).count() as f64 * 100.0 / s.len().max(1) as f64,
                b.iter().filter(|v| **v < t).count() as f64 * 100.0 / b.len().max(1) as f64
            );
        }
        report("face sharpness", s, b);
    }
}

#[test]
fn highlights_prefer_quality_and_variety() {
    use crate::highlights::{select_highlights, HighlightCandidate};
    let c = |hash: &str, base: f64, group: Option<i64>, minute: f64| HighlightCandidate {
        hash: hash.into(),
        base,
        group,
        time: Some(minute * 60.0),
    };
    let candidates = vec![
        c("burst_best", 5.0, Some(1), 0.0),
        c("burst_second", 4.9, Some(1), 0.1), // the same burst: never both
        c("same_minute", 4.8, None, 1.0),     // a minute later: repeats the moment
        c("later", 3.0, None, 120.0),
        c("much_later", 2.5, None, 300.0),
        c("poor", -3.0, None, 600.0),
    ];
    let no_vectors: HashMap<String, Vec<f32>> = HashMap::new();
    let none: HashMap<String, f64> = HashMap::new();
    let picks = select_highlights(&candidates, &no_vectors, &none, 3);
    assert_eq!(picks, vec!["burst_best", "later", "much_later"], "chronological, varied, best first");

    // Near-identical looks (CLIP) count as repeats too, even far apart in time
    let mut vectors = HashMap::new();
    vectors.insert("later".to_string(), vec![1.0f32, 0.0]);
    vectors.insert("much_later".to_string(), vec![1.0f32, 0.0]);
    vectors.insert("poor".to_string(), vec![0.0f32, 1.0]);
    vectors.insert("burst_best".to_string(), vec![0.6f32, 0.8]);
    let picks = select_highlights(&candidates, &vectors, &none, 3);
    assert!(picks.contains(&"burst_best".to_string()) && picks.contains(&"later".to_string()));
    assert!(!picks.contains(&"much_later".to_string()), "a look-alike of an earlier pick drops out");

    // Asking for more than there is returns everything once, without two from one burst
    let all = select_highlights(&candidates, &no_vectors, &none, 50);
    assert_eq!(all.len(), 5);
}

#[test]
fn gallery_names_and_escaping() {
    use crate::gallery::{gallery_folder_name, html_escape};
    assert_eq!(gallery_folder_name("Paris · June 2024"), "Paris-June-2024");
    assert_eq!(gallery_folder_name("  ///  "), "Gallery");
    assert_eq!(gallery_folder_name("Zomer in Lagos!"), "Zomer-in-Lagos");
    assert_eq!(html_escape("<b>Tom & Jerry</b>"), "&lt;b&gt;Tom &amp; Jerry&lt;/b&gt;");
}

#[test]
fn backup_remaps_library_paths() {
    use crate::backup::remap_path;
    let remaps = vec![
        (r"D:\Photos".to_string(), r"E:\Pictures\".to_string()),
        (r"D:\Photos\Phone".to_string(), r"F:\Phone".to_string()),
    ];
    assert_eq!(remap_path(r"D:\Photos\2023\a.jpg", &remaps).as_deref(), Some(r"E:\Pictures\2023\a.jpg"));
    // Case-insensitive, and the longest matching folder wins
    assert_eq!(remap_path(r"d:\photos\Phone\b.heic", &remaps).as_deref(), Some(r"F:\Phone\b.heic"));
    assert_eq!(remap_path(r"D:\Photos", &remaps).as_deref(), Some(r"E:\Pictures"));
    // A sibling folder with the same start is not inside the root
    assert_eq!(remap_path(r"D:\Photos2\c.jpg", &remaps), None);
    assert_eq!(remap_path(r"C:\Other\d.jpg", &remaps), None);
}

#[test]
fn backup_finds_library_roots() {
    use crate::backup::library_roots;
    let paths: Vec<String> = [
        r"D:\04_Media\iPhone_Photos\a.jpg",
        r"D:\04_Media\iPhone_Photos\2023\b.jpg",
        r"D:\04_Media\Camera\c.jpg",
        r"C:\Users\Maarten\Pictures\Trip\d.jpg",
        r"E:\e.jpg",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let roots = library_roots(&paths, &[r"D:\04_Media\".to_string()]);
    let got: Vec<(&str, usize)> = roots.iter().map(|r| (r.path.as_str(), r.photos)).collect();
    // The known library folder takes its photos; the rest are cut to two levels below the drive
    assert_eq!(got, vec![(r"D:\04_Media", 3), (r"C:\Users\Maarten", 1), (r"E:\", 1)]);
}

#[test]
fn backup_rewrites_paths_in_the_database() {
    use crate::backup::rewrite_paths;
    let mut conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        r"CREATE TABLE photos (hash TEXT PRIMARY KEY, current_path TEXT, staged_target TEXT);
         CREATE TABLE photo_faces (face_id TEXT PRIMARY KEY, face_thumb TEXT);
         CREATE TABLE people (id INTEGER PRIMARY KEY, cover_face_thumb TEXT);
         INSERT INTO photos VALUES ('a', 'D:\Photos\a.jpg', 'D:\Photos\Sorted'), ('b', 'C:\Elsewhere\b.jpg', NULL);
         INSERT INTO photo_faces VALUES ('f1', 'C:\Users\Old\AppData\Local\com.amazhr.lumina\faces\f1.jpg');
         INSERT INTO people VALUES (1, 'C:\Users\Old\AppData\Local\com.amazhr.lumina\faces\f1.jpg');",
    )
    .unwrap();
    let remaps = vec![
        (r"D:\Photos".to_string(), r"E:\Photos".to_string()),
        (r"C:\Users\Old\AppData\Local\com.amazhr.lumina".to_string(), r"C:\Users\New\AppData\Local\com.amazhr.lumina".to_string()),
    ];
    assert_eq!(rewrite_paths(&mut conn, &remaps).unwrap(), 1);
    let photo: (String, String) = conn
        .query_row("SELECT current_path, staged_target FROM photos WHERE hash = 'a'", [], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap();
    assert_eq!(photo, (r"E:\Photos\a.jpg".to_string(), r"E:\Photos\Sorted".to_string()));
    let other: String = conn.query_row("SELECT current_path FROM photos WHERE hash = 'b'", [], |r| r.get(0)).unwrap();
    assert_eq!(other, r"C:\Elsewhere\b.jpg");
    let face: String = conn.query_row("SELECT face_thumb FROM photo_faces", [], |r| r.get(0)).unwrap();
    let cover: String = conn.query_row("SELECT cover_face_thumb FROM people", [], |r| r.get(0)).unwrap();
    assert_eq!(face, r"C:\Users\New\AppData\Local\com.amazhr.lumina\faces\f1.jpg");
    assert_eq!(cover, face);
}

#[test]
fn backup_csv_quoting() {
    use crate::backup::{csv_date, csv_field};
    assert_eq!(csv_date("2024:04:12 12:05:26"), "2024-04-12 12:05:26");
    assert_eq!(csv_date("2024-04-12 12:05:26"), "2024-04-12 12:05:26");
    assert_eq!(csv_field("plain"), "plain");
    assert_eq!(csv_field("beach, sunset"), "\"beach, sunset\"");
    assert_eq!(csv_field("a \"quote\""), "\"a \"\"quote\"\"\"");
}

// ----------------- DUPLICATES -----------------

fn dup_row(hash: &str, path: &str, size: i64, pixels: i64, captured_at: &str, dhash: u64) -> duplicates::DupRow {
    duplicates::DupRow {
        hash: hash.into(),
        path: path.into(),
        size,
        mtime: 0,
        pixels,
        captured_at: captured_at.into(),
        dhash: Some(dhash),
        info: 0,
    }
}

#[test]
fn exact_copies_are_proven_from_the_salted_ids() {
    let copy_path = r"D:\Takeout\Family\IMG_1.jpg";
    let rows = vec![
        dup_row("aaaa", r"D:\Photos\IMG_1.jpg", 1000, 12, "", 0),
        dup_row(&salt_hash_with_path("aaaa", copy_path), copy_path, 1000, 12, "", 0),
        // Same size, but not a copy: its ID isn't derived from the original's
        dup_row("bbbb", r"D:\Photos\IMG_2.jpg", 1000, 12, "", 0),
    ];
    assert_eq!(duplicates::exact_copy_sets(&rows).into_iter().map(|mut s| { s.sort(); s }).collect::<Vec<_>>(), vec![vec![0, 1]]);
}

#[test]
fn the_copy_to_keep_is_largest_then_oldest_then_most_info() {
    let mut small = dup_row("s", r"D:\a\x.jpg", 100, 10, "2020-01-01 10:00:00", 0);
    let big = dup_row("b", r"D:\b\x.jpg", 50, 20, "2021-01-01 10:00:00", 0);
    assert_eq!(duplicates::keeper_order(&big, &small), std::cmp::Ordering::Less);
    small.pixels = 20;
    small.size = 50;
    // Same size: the older one
    assert_eq!(duplicates::keeper_order(&small, &big), std::cmp::Ordering::Less);
    let mut rated = big.clone();
    rated.captured_at = small.captured_at.clone();
    rated.info = 3;
    assert_eq!(duplicates::keeper_order(&rated, &small), std::cmp::Ordering::Less);
}

#[test]
fn same_photo_needs_the_same_shot_not_a_burst_or_a_raw() {
    use duplicates::{camera_frame, same_photo};
    assert_eq!(camera_frame(r"D:/a/DSC00645.JPG"), Some(("dsc".into(), 645)));
    assert_eq!(camera_frame(r"D:/a/IMG_7619.CR3.jpg"), Some(("img".into(), 7619)));
    assert_eq!(camera_frame(r"D:/a/2023-09-25-0495.CR3.jpg"), None);
    assert_eq!(camera_frame(r"D:/a/IMG_E7619.HEIC"), Some(("img".into(), 7619)));
    let clip = HashMap::new();
    let looks = HashMap::new();
    let t = "2017-09-13 15:14:01";
    let original = dup_row("a", r"D:/a/DSC00645.JPG", 9, 9, t, 0xff00);
    let resized = dup_row("b", r"D:/t/DSC00645.JPG", 3, 2, t, 0xff01);
    let bw = dup_row("c", r"D:/a/DSC00645BW.jpg", 9, 9, t, 0xff03);
    let next_frame = dup_row("d", r"D:/a/DSC00646.JPG", 9, 9, t, 0xff00);
    let raw = dup_row("e", r"D:/a/DSC00645.ARW", 9, 9, t, 0xff00);
    assert!(same_photo(&original, &resized, &clip, &looks));
    assert!(same_photo(&original, &bw, &clip, &looks));
    assert!(!same_photo(&original, &next_frame, &clip, &looks));
    assert!(!same_photo(&original, &raw, &clip, &looks));
    // Grouped only within one second, and never on a date without a time
    let rows = vec![original, resized, dup_row("f", r"D:/w/IMG-1-WA0001.jpg", 1, 1, "2020-05-30 00:00:00", 0), dup_row("g", r"D:/w/IMG-1-WA0002.jpg", 1, 1, "2020-05-30 00:00:00", 0)];
    let sets = duplicates::same_photo_sets(&rows, &[0, 1, 2, 3], &clip, &looks);
    assert_eq!(sets.len(), 1);
    assert_eq!(sets[0].len(), 2);

    // An export matching two burst frames doesn't join them into one set
    let rows = vec![
        dup_row("a", r"D:/a/DSC03762.JPG", 9, 9, t, 0xff00),
        dup_row("b", r"D:/d/i5659--1x-1.ARW.jpg", 9, 9, t, 0xff00),
        dup_row("c", r"D:/a/DSC03763.JPG", 9, 9, t, 0xff00),
    ];
    let looks: HashMap<String, Vec<u8>> = ["a", "b", "c"].iter().map(|h| (h.to_string(), test_look(0))).collect();
    let sets = duplicates::same_photo_sets(&rows, &[0, 1, 2], &clip, &looks);
    assert!(sets.iter().all(|s| !(s.contains(&0) && s.contains(&2))), "{sets:?}");
    // ... and joins the frame it matches best, not the first one it was compared with
    let mut looks = looks;
    looks.get_mut("a").unwrap().iter_mut().enumerate().for_each(|(i, v)| *v = v.saturating_add((i * 7 % 5) as u8));
    assert!(same_photo(&rows[0], &rows[1], &clip, &looks));
    let sets = duplicates::same_photo_sets(&rows, &[0, 1, 2], &clip, &looks);
    assert_eq!(sets.into_iter().map(|mut s| { s.sort(); s }).collect::<Vec<_>>(), vec![vec![1, 2]]);
}

// A 64x64 grey test picture: a few bars, `shift` pixels to the right
fn test_look(shift: usize) -> Vec<u8> {
    let n = duplicates::LOOK_EDGE as usize;
    (0..n * n).map(|i| if ((i % n + n - shift) / 7 + i / n / 13).is_multiple_of(2) { 40 } else { 200 }).collect()
}

#[test]
fn file_names_tell_a_copy_from_a_burst() {
    use duplicates::{NamesSay::*, names_say};
    // Copies and edits of one shot
    assert_eq!(names_say(r"D:/a/IMG_5748.CR3.jpg", r"D:/d/IMG_5748_1.CR3.jpg"), SameShot);
    assert_eq!(names_say(r"D:/a/IMG_4187.HEIC", r"D:/a/IMG_E4187.HEIC"), SameShot);
    assert_eq!(names_say(r"D:/t/20140208_025350.jpg", r"D:/t/20140208_025350-edited.jpg"), SameShot);
    assert_eq!(names_say(r"D:/t/IMG_20180922_111851.jpg", r"D:/t/IMG_20180922_111851-EFFECTS-edited.jpg"), SameShot);
    assert_eq!(names_say(r"D:/t/IMG20260912042644.jpg", r"D:/t/IMG20260912042644~2.jpg"), SameShot);
    assert_eq!(names_say(r"D:/a/DSC00467.JPG", r"D:/b/MAARTEN - DSC00467(1).JPG"), SameShot);
    // Burst frames
    assert_eq!(names_say(r"D:/t/IMG20261014172951.jpg", r"D:/t/IMG20261014172951_01.jpg"), OtherShot);
    assert_eq!(names_say(r"D:/t/IMG_20171018_213508_012.jpg", r"D:/t/IMG_20171018_213508_008.jpg"), OtherShot);
    assert_eq!(names_say(r"D:/t/IMG_20210926_105547__01.jpg", r"D:/t/IMG_20210926_105547.jpg"), OtherShot);
    assert_eq!(names_say(r"D:/a/IMG_1835.HEIC", r"D:/a/IMG_E1836.HEIC"), OtherShot);
    // Nothing to go on
    assert_eq!(names_say(r"D:/i/BJZH8955.JPG", r"D:/i/JHBL1609.JPG"), Unknown);
    assert_eq!(names_say(r"D:/a/holiday-beach.jpg", r"D:/a/holiday-sunset.jpg"), Unknown);
}

#[test]
fn unrelated_names_need_matching_thumbnails() {
    use duplicates::{same_photo, same_photo_by_data};
    let clip = HashMap::new();
    let t = "2026-04-25 13:04:48";
    let a = dup_row("a", r"D:\i\BJZH8955.JPG", 9, 9, t, 0xff00);
    let b = dup_row("b", r"D:\i\JHBL1609.JPG", 9, 9, t, 0xff00);
    assert_eq!(same_photo_by_data(&a, &b, &clip), None);
    // No thumbnails: not the same photo
    assert!(!same_photo(&a, &b, &clip, &HashMap::new()));
    let looks = |sb: usize| -> HashMap<String, Vec<u8>> { [("a".to_string(), test_look(0)), ("b".to_string(), test_look(sb))].into() };
    assert!(same_photo(&a, &b, &clip, &looks(0)));
    // Something moved
    assert!(!same_photo(&a, &b, &clip, &looks(3)));
    // A brighter, recompressed copy still matches
    let mut brighter = looks(0);
    brighter.get_mut("b").unwrap().iter_mut().enumerate().for_each(|(i, v)| *v = (*v as u32 * 9 / 10 + 20 + (i % 3) as u32) as u8);
    assert!(same_photo(&a, &b, &clip, &brighter));
}

#[test]
fn staging_duplicates_gives_the_kept_copy_their_stars_tags_people_and_albums() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE photos (hash TEXT PRIMARY KEY, rating INTEGER, flag TEXT, color_label TEXT, ai_caption TEXT, staged_target TEXT);
         CREATE TABLE photo_tags (hash TEXT, tag TEXT, PRIMARY KEY (hash, tag));
         CREATE TABLE photo_people (hash TEXT, person_name TEXT, PRIMARY KEY (hash, person_name));
         CREATE TABLE album_photos (album_id INTEGER, hash TEXT, PRIMARY KEY (album_id, hash));
         INSERT INTO photos VALUES ('keep', 2, NULL, NULL, '', NULL), ('extra', 4, 'pick', 'red', 'A beach', NULL);
         INSERT INTO photo_tags VALUES ('keep', 'sea'), ('extra', 'sea'), ('extra', 'holiday');
         INSERT INTO photo_people VALUES ('extra', 'Anna');
         INSERT INTO album_photos VALUES (7, 'extra');",
    )
    .unwrap();
    duplicates::merge_into_keeper(&conn, "keep", "extra").unwrap();
    let (rating, flag, label, caption): (i64, String, String, String) = conn
        .query_row("SELECT rating, flag, color_label, ai_caption FROM photos WHERE hash = 'keep'", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    assert_eq!((rating, flag.as_str(), label.as_str(), caption.as_str()), (4, "pick", "red", "A beach"));
    let count = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM photo_tags WHERE hash = 'keep'"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM photo_people WHERE hash = 'keep'"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM album_photos WHERE hash = 'keep'"), 1);
}

// Duplicates in a real library (read-only): LUMINA_DIAG_DB=<path to library.db> cargo test --lib duplicates_in_library -- --ignored --nocapture
#[test]
#[ignore]
fn duplicates_in_library() {
    let Ok(db) = std::env::var("LUMINA_DIAG_DB") else {
        eprintln!("Set LUMINA_DIAG_DB");
        return;
    };
    let conn = Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let thumbs = std::path::Path::new(&db).parent().unwrap().join("thumbnails");
    let started = Instant::now();
    let (sets, photos) = duplicates::find_duplicate_sets(&conn, None, &thumbs).unwrap();
    let count = |kind: &str| {
        let s: Vec<&duplicates::DuplicateSet> = sets.iter().filter(|s| s.kind == kind).collect();
        (s.len(), s.iter().map(|s| s.hashes.len() - 1).sum::<usize>())
    };
    eprintln!("{photos} photos in {} ms", started.elapsed().as_millis());
    eprintln!("exact: {:?} (sets, extra files)", count("exact"));
    eprintln!("same photo: {:?} (sets, extra files)", count("same_photo"));
    let path = |h: &str| conn.query_row("SELECT current_path FROM photos WHERE hash = ?1", params![h], |r| r.get::<_, String>(0)).unwrap();
    for set in sets.iter().filter(|s| s.kind == "same_photo").step_by(997).take(8) {
        eprintln!("--");
        for h in &set.hashes {
            eprintln!("  {h} {}", path(h));
        }
    }
}

// Real Recycle Bin on each drive (moves scratch files there): LUMINA_RECYCLE_DIRS="C:\tmp;D:\tmp" cargo test --lib recycle_on_drives -- --ignored --nocapture
#[test]
#[ignore]
fn recycle_on_drives() {
    let Ok(dirs) = std::env::var("LUMINA_RECYCLE_DIRS") else {
        eprintln!("Set LUMINA_RECYCLE_DIRS");
        return;
    };
    for dir in dirs.split(';') {
        let dir = std::path::Path::new(dir).join("lumina-recycle-test");
        std::fs::create_dir_all(&dir).unwrap();
        let files: Vec<std::path::PathBuf> = (0..3)
            .map(|i| {
                let p = dir.join(format!("recycle-test-{i}.txt"));
                std::fs::write(&p, b"Lumina recycle test").unwrap();
                p
            })
            .collect();
        let info = crate::recycle::bin_info(&dir);
        eprintln!("{info:?}");
        let started = Instant::now();
        let outcome = crate::recycle::recycle(&files);
        eprintln!(
            "  gone {} failed {:?} refused {} in {} ms",
            outcome.gone.len(),
            outcome.failed,
            outcome.refused_permanent,
            started.elapsed().as_millis()
        );
        if std::env::var("LUMINA_EXPECT_REFUSED").is_ok() {
            // Nothing may be deleted when the Recycle Bin can't take it
            assert!(outcome.refused_permanent);
            assert!(files.iter().all(|p| p.exists()));
            let _ = std::fs::remove_dir_all(&dir);
        } else {
            assert_eq!(outcome.gone.len(), 3);
            assert!(!outcome.refused_permanent);
            let _ = std::fs::remove_dir(&dir);
        }
    }
}

#[test]
fn trash_sidecars_travel_and_orphans_are_found() {
    let root = std::env::temp_dir().join(format!("lumina-trash-sidecars-{}", std::process::id()));
    let trash = root.join("_Trash");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&trash).unwrap();
    for name in ["a.jpg", "a.jpg.xmp", "b.xmp", "c.cr2", "c.jpg", "c.xmp", "d.nef", "d.xmp"] {
        std::fs::write(trash.join(name), b"x").unwrap();
    }
    // Only c.jpg leaves while c.cr2 stays: c.xmp belongs to the RAW and stays too
    let leaving = vec![trash.join("a.jpg"), trash.join("c.jpg"), trash.join("d.nef")];
    let found = crate::files::sidecars_for_many(&leaving);
    assert_eq!(found.get(&trash.join("a.jpg")), Some(&vec![trash.join("a.jpg.xmp")]));
    assert_eq!(found.get(&trash.join("c.jpg")), None);
    assert_eq!(found.get(&trash.join("d.nef")), Some(&vec![trash.join("d.xmp")]));

    // b.xmp has no photo left; the others still have theirs
    let orphans = crate::files::orphan_trash_sidecars(&root.to_string_lossy());
    assert_eq!(orphans, vec![trash.join("b.xmp")]);
    let _ = std::fs::remove_dir_all(&root);
}

// A Mac's helper file ("._name.jpg") is no photo, and a damaged file is flagged once and not tried at every scan
#[test]
fn helper_files_are_left_out_and_damaged_files_tried_once() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina-damaged-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(&library).unwrap();
    image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 4) as u8, (y * 5) as u8, 9])).save(library.join("a.jpg")).unwrap();
    let mut helper = vec![0x00, 0x05, 0x16, 0x07];
    helper.resize(4096, 0xff);
    fs::write(library.join("._a.jpg"), &helper).unwrap();
    // A JPEG that is cut off right after its start
    fs::write(library.join("broken.jpg"), [0xff, 0xd8, 0xff, 0xe0, 0, 16, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 1]).unwrap();
    let host: SharedHost = Arc::new(DirHost(data));
    let conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let root = library.to_string_lossy().to_string();
    let wait = || {
        while thumbs::thumbnail_passes_running() {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    };
    let names = |photos: &[PhotoItem]| {
        let mut names: Vec<String> = photos.iter().map(|p| p.name.clone()).collect();
        names.sort();
        names
    };
    let scanned = rt.block_on(scan::scan_folder(host.clone(), root.clone(), None)).unwrap();
    assert_eq!(names(&scanned), ["a.jpg", "broken.jpg"]);
    wait();
    let damaged = |conn: &Connection| -> Vec<String> {
        conn.prepare("SELECT current_path FROM photos WHERE damaged = 1").unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap().flatten().collect()
    };
    assert_eq!(damaged(&conn).len(), 1);
    assert!(damaged(&conn)[0].ends_with("broken.jpg"));
    assert!(scan::index_new_file(host.clone(), &root, &library.join("._a.jpg")).is_err());

    // A row a helper file got from an earlier version is forgotten by the next scan; and that scan doesn't
    // try the damaged file again (nothing about it is written: its revision stays)
    conn.execute("INSERT INTO photos (hash, current_path, damaged) VALUES ('helper1', ?1, 1)", [library.join("._a.jpg").to_string_lossy().to_string()]).unwrap();
    let rev_of_broken = |conn: &Connection| conn.query_row("SELECT rev FROM photos WHERE current_path LIKE '%broken.jpg'", [], |r| r.get::<_, i64>(0)).unwrap();
    let before = rev_of_broken(&conn);
    let scanned = rt.block_on(scan::scan_folder(host.clone(), root.clone(), None)).unwrap();
    wait();
    assert_eq!(names(&scanned), ["a.jpg", "broken.jpg"]);
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM photos WHERE hash = 'helper1'", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(rev_of_broken(&conn), before);
    assert_eq!(names(&scan::list_library_photos(&*host, &root).unwrap()), ["a.jpg", "broken.jpg"]);
    drop(conn);
    let _ = fs::remove_dir_all(&base);
}

// Emptying _Trash takes the photos whose move there was applied; one only staged for it stays where it is
#[test]
fn emptying_trash_leaves_photos_that_were_only_staged() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina-trash-staged-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    std::fs::create_dir_all(library.join("_Trash")).unwrap();
    let (moved, staged) = (library.join("_Trash").join("gone.jpg"), library.join("keep.jpg"));
    std::fs::write(&moved, b"moved to the trash").unwrap();
    std::fs::write(&staged, b"only staged").unwrap();
    let host: SharedHost = Arc::new(DirHost(data));
    let conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    conn.execute("INSERT INTO photos (hash, current_path, subfolder) VALUES ('m1', ?1, '_Trash')", [moved.to_string_lossy().to_string()]).unwrap();
    conn.execute("INSERT INTO photos (hash, current_path, subfolder, staged_target) VALUES ('s1', ?1, '', '_Trash')", [staged.to_string_lossy().to_string()]).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let root = library.to_string_lossy().to_string();
    assert_eq!(rt.block_on(crate::files::trash_summary(host.clone(), root.clone())).unwrap().photos, 1);
    let result = rt.block_on(crate::files::empty_library_trash_to_os(host.clone(), root, Some(true))).unwrap();
    assert_eq!((result.recycled, result.removed_hashes.as_slice()), (1, ["m1".to_string()].as_slice()));
    assert!(!moved.exists() && staged.exists());
    let left: Vec<String> = conn.prepare("SELECT hash FROM photos").unwrap().query_map([], |r| r.get(0)).unwrap().flatten().collect();
    assert_eq!(left, vec!["s1".to_string()]);
    drop(conn);
    let _ = std::fs::remove_dir_all(&base);
}

// A copy stands in for its original only when all of it is the same
#[test]
fn a_copy_is_checked_whole_before_its_original_goes() {
    let dir = std::env::temp_dir().join(format!("lumina-copy-safe-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (original, copy) = (dir.join("a.jpg"), dir.join("b.jpg"));
    let mut bytes = vec![5u8; 300_000];
    std::fs::write(&original, &bytes).unwrap();
    std::fs::write(&copy, &bytes).unwrap();
    assert!(crate::files::copy_is_safe(&original, &copy).is_ok());
    // The same size, the same first and last 64 KB, another middle
    bytes[150_000] = 6;
    std::fs::write(&copy, &bytes).unwrap();
    assert!(crate::files::copy_is_safe(&original, &copy).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn takeout_and_folder_dates() {
    use crate::exif_meta::{fallback_photo_date, takeout_photo_date};
    let root = std::env::temp_dir().join(format!("lumina-takeout-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let part1 = root.join("Takeout").join("Google Photos").join("Family");
    let part2 = root.join("Takeout").join("Google Photos (2)").join("Family");
    std::fs::create_dir_all(&part1).unwrap();
    std::fs::create_dir_all(&part2).unwrap();
    let json = |secs: u64| format!("{{\"photoTakenTime\": {{\"timestamp\": \"{secs}\"}}}}");
    // 24 Nov 2022 18:15:10 UTC
    let taken = 1_669_313_710u64;

    // Same folder, newest naming
    std::fs::write(part1.join("a.jpg"), b"x").unwrap();
    std::fs::write(part1.join("a.jpg.supplemental-metadata.json"), json(taken)).unwrap();
    // Older naming, and a "(1)" duplicate
    std::fs::write(part1.join("b(1).jpg"), b"x").unwrap();
    std::fs::write(part1.join("b.jpg(1).json"), json(taken + 60)).unwrap();
    // "-edited" uses the original's JSON
    std::fs::write(part1.join("c-edited.jpg"), b"x").unwrap();
    std::fs::write(part1.join("c.jpg.json"), json(taken + 120)).unwrap();
    // JSON in another part of the export
    std::fs::write(part1.join("d.jpg"), b"x").unwrap();
    std::fs::write(part2.join("d.jpg.supplemental-metadata.json"), json(taken + 180)).unwrap();

    for (name, offset) in [("a.jpg", 0), ("b(1).jpg", 60), ("c-edited.jpg", 120), ("d.jpg", 180)] {
        let got = takeout_photo_date(&part1.join(name)).unwrap_or_else(|| panic!("no Takeout date for {name}"));
        // Local time: within a day of the UTC moment, on the right minute
        assert!(got.starts_with("2022-11-2"), "{name}: {got}");
        let expected_min_sec = format!("{:02}:{:02}", (15 + offset / 60) % 60, 10);
        assert!(got.ends_with(&expected_min_sec), "{name}: {got}");
    }
    assert_eq!(takeout_photo_date(&part1.join("none.jpg")), None);

    // No JSON: the folder's year wins over a later file time (when the files were copied)
    let year_dir = root.join("New Zealand 2018");
    std::fs::create_dir_all(&year_dir).unwrap();
    let f = year_dir.join("beach.jpg");
    std::fs::write(&f, b"x").unwrap();
    let meta = std::fs::metadata(&f).unwrap();
    assert_eq!(fallback_photo_date(&f, Some(&meta)), "2018-01-01 00:00:00");
    // A range of years says nothing
    let range_dir = root.join("Holidays 2018-2020");
    std::fs::create_dir_all(&range_dir).unwrap();
    let g = range_dir.join("x.jpg");
    std::fs::write(&g, b"x").unwrap();
    let meta = std::fs::metadata(&g).unwrap();
    assert!(!fallback_photo_date(&g, Some(&meta)).starts_with("2018-01-01"));
    // A date in the name still comes first
    let h = year_dir.join("IMG_20190305_101010.jpg");
    std::fs::write(&h, b"x").unwrap();
    let meta = std::fs::metadata(&h).unwrap();
    assert_eq!(fallback_photo_date(&h, Some(&meta)), "2019-03-05 10:10:10");
    let _ = std::fs::remove_dir_all(&root);
}

// Which photos the next scan re-dates (read-only): LUMINA_DIAG_DB=<library.db> cargo test --lib redate_in_library -- --ignored --nocapture
#[test]
#[ignore]
fn redate_in_library() {
    let Ok(db) = std::env::var("LUMINA_DIAG_DB") else {
        eprintln!("Set LUMINA_DIAG_DB");
        return;
    };
    let conn = Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let rows: Vec<(String, String)> = conn
        .prepare("SELECT current_path, COALESCE(captured_at, '') FROM photos")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .flatten()
        .collect();
    let started = Instant::now();
    let mut changes: HashMap<String, usize> = HashMap::new();
    let mut samples: Vec<String> = Vec::new();
    for (path, captured) in &rows {
        let p = std::path::Path::new(path);
        let Ok(meta) = std::fs::metadata(p) else { continue };
        if !crate::exif_meta::is_old_creation_time_date(p, captured, &meta) {
            continue;
        }
        let new = crate::exif_meta::fallback_photo_date(p, Some(&meta));
        let source = if crate::exif_meta::takeout_photo_date(p).is_some() { "takeout json" } else { "folder year" };
        *changes.entry(format!("{source}: {} -> {}", &captured[..4.min(captured.len())], &new[..4.min(new.len())])).or_default() += 1;
        if samples.len() < 12 && (samples.len() % 2 == 0 || source == "folder year") {
            samples.push(format!("{captured} -> {new}  {path}"));
        }
    }
    eprintln!("{} photos checked in {} ms", rows.len(), started.elapsed().as_millis());
    let mut list: Vec<_> = changes.into_iter().collect();
    list.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, n) in list.iter().take(25) {
        eprintln!("{n:6}  {k}");
    }
    eprintln!("total {}", list.iter().map(|x| x.1).sum::<usize>());
    for s in samples {
        eprintln!("  {s}");
    }
}

#[test]
fn whatsapp_media_by_name_and_folder() {
    use crate::imaging::is_whatsapp_media;
    use std::path::Path;
    assert!(is_whatsapp_media(Path::new(r"D:/Photos/IMG-20200313-WA0014.jpg")));
    assert!(is_whatsapp_media(Path::new(r"D:/Photos/IMG-20171127-WA0007-edited.jpg")));
    assert!(is_whatsapp_media(Path::new(r"D:/Phone/WhatsApp Images/Sent/photo.jpg")));
    assert!(!is_whatsapp_media(Path::new(r"D:/Photos/IMG_20200313_101010.jpg")));
    assert!(!is_whatsapp_media(Path::new(r"D:/Photos/HAWAII-WAVE.jpg")));
    assert!(!is_whatsapp_media(Path::new(r"D:/Photos/x-wa12.jpg")));
}

#[test]
fn screen_sized_jpeg_is_not_a_screenshot() {
    use crate::imaging::is_likely_screenshot;
    use std::path::Path;
    let img = image::DynamicImage::new_rgb8(8, 8);
    let dims = Some((1080, 1920));
    assert!(!is_likely_screenshot(Path::new("IMG-20200313-WA0014.jpg"), "", Some(&img), dims));
    assert!(is_likely_screenshot(Path::new("IMG_5107.PNG"), "", Some(&img), dims));
    assert!(is_likely_screenshot(Path::new("Screenshot_20180320-155259.jpg"), "", Some(&img), dims));
}

// ----------------- VIDEO CONTAINERS -----------------

fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut b = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    b.extend_from_slice(kind);
    b.extend_from_slice(body);
    b
}

fn test_mvhd(version: u8, created_1904: u64, timescale: u32, duration: u64) -> Vec<u8> {
    let mut b = vec![version, 0, 0, 0];
    if version == 1 {
        b.extend_from_slice(&created_1904.to_be_bytes());
        b.extend_from_slice(&created_1904.to_be_bytes());
        b.extend_from_slice(&timescale.to_be_bytes());
        b.extend_from_slice(&duration.to_be_bytes());
    } else {
        b.extend_from_slice(&(created_1904 as u32).to_be_bytes());
        b.extend_from_slice(&(created_1904 as u32).to_be_bytes());
        b.extend_from_slice(&timescale.to_be_bytes());
        b.extend_from_slice(&(duration as u32).to_be_bytes());
    }
    b.extend_from_slice(&[0u8; 80]);
    mp4_box(b"mvhd", &b)
}

// A video track: tkhd with the rotation matrix of `a, b` (16.16) and a size, hdlr 'vide', stsd with `codec`
fn test_video_trak(a: i32, b: i32, width: u32, height: u32, codec: &[u8; 4]) -> Vec<u8> {
    let mut tkhd = vec![0u8; 40];
    tkhd.extend_from_slice(&a.to_be_bytes());
    tkhd.extend_from_slice(&b.to_be_bytes());
    tkhd.extend_from_slice(&[0u8; 28]);
    tkhd.extend_from_slice(&(width << 16).to_be_bytes());
    tkhd.extend_from_slice(&(height << 16).to_be_bytes());
    let mut hdlr = vec![0u8; 8];
    hdlr.extend_from_slice(b"vide");
    hdlr.extend_from_slice(&[0u8; 12]);
    let mut stsd = vec![0, 0, 0, 0, 0, 0, 0, 1];
    stsd.extend_from_slice(&86u32.to_be_bytes());
    stsd.extend_from_slice(codec);
    stsd.extend_from_slice(&[0u8; 78]);
    let stbl = mp4_box(b"stbl", &mp4_box(b"stsd", &stsd));
    let mdia = [mp4_box(b"hdlr", &hdlr), mp4_box(b"minf", &stbl)].concat();
    mp4_box(b"trak", &[mp4_box(b"tkhd", &tkhd), mp4_box(b"mdia", &mdia)].concat())
}

// QuickTime metadata as iPhones write it: keys + ilst with UTF-8 values
fn test_apple_meta(entries: &[(&str, &str)]) -> Vec<u8> {
    let mut keys = vec![0u8, 0, 0, 0];
    keys.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    let mut ilst = Vec::new();
    for (i, (name, value)) in entries.iter().enumerate() {
        keys.extend_from_slice(&((name.len() + 8) as u32).to_be_bytes());
        keys.extend_from_slice(b"mdta");
        keys.extend_from_slice(name.as_bytes());
        let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
        data.extend_from_slice(value.as_bytes());
        ilst.extend(mp4_box(&((i + 1) as u32).to_be_bytes(), &mp4_box(b"data", &data)));
    }
    let hdlr = mp4_box(b"hdlr", &[0u8; 24]);
    mp4_box(b"meta", &[hdlr, mp4_box(b"keys", &keys), mp4_box(b"ilst", &ilst)].concat())
}

#[test]
fn video_meta_reads_an_iphone_movie() {
    // 2024-04-05 15:34:38 UTC, 12.5 s, portrait (rotated 90), HEVC, Ghent, recorded at 17:34:38 local time
    let created = 1_712_331_278u64 + 2_082_844_800;
    let moov = [
        test_mvhd(0, created, 600, 7500),
        test_video_trak(0, 0x10000, 1920, 1080, b"hvc1"),
        test_apple_meta(&[
            ("com.apple.quicktime.location.ISO6709", "+51.0543+003.7174+012.000/"),
            ("com.apple.quicktime.make", "Apple"),
            ("com.apple.quicktime.model", "iPhone 13"),
            ("com.apple.quicktime.creationdate", "2024-04-05T17:34:38+0200"),
        ]),
    ]
    .concat();
    let m = video_meta::parse_moov(&moov);
    assert_eq!(m.duration_ms, Some(12_500));
    assert_eq!(m.created_utc, Some(1_712_331_278));
    assert_eq!(m.rotation, 90);
    assert_eq!((m.width, m.height), (1080, 1920));
    assert_eq!(m.codec.as_deref(), Some("hvc1"));
    assert_eq!((m.lat, m.lon), (Some(51.0543), Some(3.7174)));
    assert_eq!((m.make.as_deref(), m.model.as_deref()), (Some("Apple"), Some("iPhone 13")));
    assert_eq!(m.local_created.as_deref(), Some("2024-04-05 17:34:38"));
}

#[test]
fn video_meta_reads_version_1_headers_and_android_location() {
    let created = 1_600_000_000u64 + 2_082_844_800;
    let mut xyz = (18u16).to_be_bytes().to_vec();
    xyz.extend_from_slice(&[0x15, 0xc7]);
    xyz.extend_from_slice(b"-33.8688+151.2093/");
    let udta = mp4_box(b"udta", &mp4_box(&[0xA9, b'x', b'y', b'z'], &xyz));
    let moov = [test_mvhd(1, created, 90_000, 90_000 * 3), test_video_trak(0x10000, 0, 3840, 2160, b"avc1"), udta].concat();
    let m = video_meta::parse_moov(&moov);
    assert_eq!(m.duration_ms, Some(3000));
    assert_eq!(m.created_utc, Some(1_600_000_000));
    assert_eq!((m.rotation, m.width, m.height), (0, 3840, 2160));
    assert_eq!((m.lat, m.lon), (Some(-33.8688), Some(151.2093)));
    assert_eq!(m.local_created, None);
}

#[test]
fn video_meta_treats_a_zero_date_as_unknown() {
    let m = video_meta::parse_moov(&[test_mvhd(0, 0, 1000, 500), test_video_trak(-0x10000, 0, 640, 480, b"mp4v")].concat());
    assert_eq!(m.created_utc, None);
    assert_eq!((m.rotation, m.width, m.height), (180, 640, 480));
}

#[test]
fn iso6709_locations() {
    assert_eq!(video_meta::parse_iso6709("+51.0543+003.7174+012.000/"), Some((51.0543, 3.7174)));
    assert_eq!(video_meta::parse_iso6709("-33.8688+151.2093/"), Some((-33.8688, 151.2093)));
    assert_eq!(video_meta::parse_iso6709("+00.0000+000.0000/"), None);
    assert_eq!(video_meta::parse_iso6709("garbage"), None);
}

#[test]
fn video_meta_finds_moov_after_the_media_data() {
    let dir = std::env::temp_dir().join("lumina_video_meta_test");
    let _ = fs::create_dir_all(&dir);
    let file = dir.join("clip.mp4");
    let moov = mp4_box(b"moov", &[test_mvhd(0, 3_800_000_000, 1000, 4200), test_video_trak(0x10000, 0, 1280, 720, b"avc1")].concat());
    let data = [mp4_box(b"ftyp", b"isom\0\0\0\0"), mp4_box(b"mdat", &vec![7u8; 100_000]), moov].concat();
    fs::write(&file, data).unwrap();
    let m = video_meta::read_video_meta(&file);
    assert_eq!(m.duration_ms, Some(4200));
    assert_eq!((m.width, m.height), (1280, 720));
    let _ = fs::remove_dir_all(&dir);
}

// Reads every video in LUMINA_DIAG_DIR (dates, codecs, places) and grabs frames for a sample of each type
// into LUMINA_DIAG_OUT, with timings
#[test]
#[ignore]
fn videos_in_library() {
    let (Ok(dir), Ok(out)) = (std::env::var("LUMINA_DIAG_DIR"), std::env::var("LUMINA_DIAG_OUT")) else {
        eprintln!("Set LUMINA_DIAG_DIR and LUMINA_DIAG_OUT");
        return;
    };
    let files: Vec<PathBuf> = WalkDir::new(&dir)
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| video_meta::is_video_path(p))
        .collect();
    let started = Instant::now();
    let mut codecs: HashMap<String, usize> = HashMap::new();
    let (mut dated, mut placed, mut rotated, mut camera) = (0, 0, 0, 0);
    let mut by_type: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for f in &files {
        let pass = video_meta::extract_video_pass(f);
        let meta = video_meta::read_video_meta(f);
        *codecs.entry(meta.codec.clone().unwrap_or_else(|| "-".into())).or_default() += 1;
        dated += (meta.local_created.is_some() || meta.created_utc.is_some()) as usize;
        placed += pass.lat.is_some() as usize;
        rotated += (meta.rotation != 0) as usize;
        camera += (!pass.camera_model.is_empty()) as usize;
        let ext = f.extension().unwrap().to_string_lossy().to_lowercase();
        by_type.entry(format!("{ext}/{}", meta.codec.unwrap_or_default())).or_default().push(f.clone());
    }
    eprintln!(
        "{} videos in {} ms: container date {dated}, place {placed}, rotated {rotated}, camera {camera}",
        files.len(),
        started.elapsed().as_millis()
    );
    eprintln!("codecs: {codecs:?}");
    let out = PathBuf::from(out);
    let _ = fs::create_dir_all(&out);
    for (kind, list) in by_type {
        for f in list.iter().take(3) {
            let t = Instant::now();
            let rotation = video_meta::read_video_meta(f).rotation;
            match video_frames::grab_frames(f, rotation) {
                Some(g) => {
                    let stem = f.file_stem().unwrap().to_string_lossy().to_string();
                    for (n, img) in g.frames.iter().enumerate() {
                        let _ = img.to_rgb8().save(out.join(format!("{stem}_{n}.jpg")));
                    }
                    eprintln!(
                        "{kind:12} {:40} {} frames {}x{} {} ms long, grabbed in {} ms",
                        f.file_name().unwrap().to_string_lossy(),
                        g.frames.len(),
                        g.width,
                        g.height,
                        g.duration_ms,
                        t.elapsed().as_millis()
                    );
                }
                None => eprintln!("{kind:12} {:40} NO FRAMES ({} ms)", f.file_name().unwrap().to_string_lossy(), t.elapsed().as_millis()),
            }
        }
    }
}

// ----------------- LIVE PHOTOS -----------------

fn live(stem: &str, at: &'static str, video_ms: Option<u64>) -> video_meta::LiveCandidate<'static> {
    video_meta::LiveCandidate { stem: stem.to_string(), captured_at: at, is_video: video_ms.is_some(), duration_ms: video_ms, still: video_ms.is_none() }
}

#[test]
fn live_photo_clips_pair_with_their_photo() {
    let items = [
        live("img_4368", "2025-09-12 15:25:44", None),
        live("img_4368", "2025-09-12 15:25:43", Some(2_800)),
        // Same name a year earlier (the counter wrapped): another photo
        live("img_4368", "2024-06-01 10:00:00", None),
    ];
    assert_eq!(video_meta::pair_live_photos(&items), vec![(0, 1)]);
}

#[test]
fn live_photo_needs_a_short_clip_close_in_time() {
    // A real video with the same name, or a clip minutes later, is not the photo's
    assert!(video_meta::pair_live_photos(&[live("img_1", "2025-01-01 10:00:00", None), live("img_1", "2025-01-01 10:00:01", Some(45_000))]).is_empty());
    assert!(video_meta::pair_live_photos(&[live("img_1", "2025-01-01 10:00:00", None), live("img_1", "2025-01-01 10:05:00", Some(3_000))]).is_empty());
    assert!(video_meta::pair_live_photos(&[live("img_1", "2025-01-01 10:00:00", None), live("img_2", "2025-01-01 10:00:00", Some(3_000))]).is_empty());
}

#[test]
fn live_photo_clip_in_utc_still_pairs() {
    // The clip's time came from UTC: two hours (summer time) off, to the second
    let items = [live("img_9", "2024-07-10 14:00:02", None), live("img_9", "2024-07-10 12:00:00", Some(3_000))];
    assert_eq!(video_meta::pair_live_photos(&items), vec![(0, 1)]);
    // Two hours and five minutes off is something else
    let items = [live("img_9", "2024-07-10 14:05:00", None), live("img_9", "2024-07-10 12:00:00", Some(3_000))];
    assert!(video_meta::pair_live_photos(&items).is_empty());
}

#[test]
fn date_seconds_counts_days_across_months() {
    let a = video_meta::date_seconds("2024-02-28 23:59:59").unwrap();
    let b = video_meta::date_seconds("2024-03-01 00:00:00").unwrap();
    assert_eq!(b - a, 86_400 + 1);
    assert_eq!(video_meta::date_seconds("1970-01-01 00:00:00"), Some(0));
}

#[test]
fn video_faces_remember_their_frame() {
    let id = video_frames::face_frame_id("ab12cd34ef56ab78", 3, (0.25, 0.4, 0.1, 0.1));
    assert_eq!(id, "ab12cd34ef56ab78_f3_25_40");
    assert_eq!(video_frames::frame_of_face(&id), Some(3));
    // A photo's face id has no frame
    assert_eq!(video_frames::frame_of_face("ab12cd34ef56ab78_25_40"), None);
}

// Faces in the stored frames of the library's videos (read-only): how many each frame has, and how many
// people are kept per video. Face crops go to LUMINA_DIAG_OUT.
// PowerShell: $env:LUMINA_DIAG_OUT="<folder>"; cargo test --release --lib video_faces_in_library -- --ignored --nocapture
#[test]
#[ignore]
fn video_faces_in_library() {
    let Ok(out) = std::env::var("LUMINA_DIAG_OUT") else {
        eprintln!("Set LUMINA_DIAG_OUT");
        return;
    };
    let app_dir = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap()).join("com.amazhr.lumina");
    let models = FaceModels::load(&app_dir.join("models")).expect("face models");
    let frames_dir = video_frames::frames_dir(&app_dir);
    let conn = Connection::open_with_flags(app_dir.join("library.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let hashes: Vec<String> = conn
        .prepare("SELECT hash FROM photos WHERE media_type = 'video' AND COALESCE(duration_ms, 0) > 4000 ORDER BY captured_at DESC LIMIT 40")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .flatten()
        .collect();
    let out = PathBuf::from(out);
    let _ = fs::create_dir_all(&out);
    let started = Instant::now();
    let (mut detections, mut kept) = (0, 0);
    for h in &hashes {
        let per_frame: Vec<usize> = video_frames::frame_paths(&frames_dir, h)
            .iter()
            .filter_map(|p| image::open(p).ok())
            .map(|img| models.analyze(&img).unwrap_or_default().iter().filter(|f| face_scan::is_usable_face(&img, f.detection.bbox)).count())
            .collect();
        let faces = face_scan::video_faces(&models, h, &frames_dir, &out, &[]).unwrap_or_default();
        detections += per_frame.iter().sum::<usize>();
        kept += faces.len();
        eprintln!("{h}: faces per frame {per_frame:?} -> {} kept {:?}", faces.len(), faces.iter().map(|f| &f.face.face_id).collect::<Vec<_>>());
    }
    eprintln!("{} videos in {} ms: {detections} detections, {kept} faces kept", hashes.len(), started.elapsed().as_millis());
}

// ----------------- LIBRARIES -----------------

fn library_of(conn: &Connection, hash: &str) -> (Option<String>, Option<String>) {
    conn.query_row(
        "SELECT l.root, p.rel_path FROM photos p LEFT JOIN libraries l ON l.id = p.library_id WHERE p.hash = ?1",
        params![hash],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .unwrap()
}

fn add_photo(conn: &Connection, hash: &str, path: &str) {
    conn.execute("INSERT INTO photos (hash, current_path) VALUES (?1, ?2)", params![hash, path]).unwrap();
}

#[test]
fn libraries_are_worked_out_for_an_older_database() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(
        r"CREATE TABLE photos (hash TEXT PRIMARY KEY, current_path TEXT, subfolder TEXT);
         INSERT INTO photos VALUES ('a', 'D:\04_Media\Photos\2023\a.jpg', '2023'), ('b', 'D:\04_Media\Photos\b.jpg', ''),
                                   ('c', 'E:\Phone\DCIM\c.jpg', 'DCIM'), ('v', 'D:\04_Media\Videos\v.mp4', ''),
                                   ('w', 'F:\Work\w.jpg', ''), ('x', 'F:\Other\x.jpg', '');
         PRAGMA user_version = 1;",
    )
    .unwrap();
    db::migrate(&conn).unwrap();
    let roots: Vec<String> = libraries::list(&conn).unwrap().into_iter().map(|l| l.root).collect();
    // Photos and Videos are folded into their shared parent; folders on a drive root stay apart
    assert_eq!(roots, vec![r"D:\04_Media", r"E:\Phone\DCIM", r"F:\Other", r"F:\Work"]);
    assert_eq!(library_of(&conn, "a"), (Some(r"D:\04_Media".into()), Some("Photos/2023/a.jpg".into())));
    assert_eq!(library_of(&conn, "v").1.as_deref(), Some("Videos/v.mp4"));
    assert_eq!(library_of(&conn, "c"), (Some(r"E:\Phone\DCIM".into()), Some("c.jpg".into())));
    // Running it again changes nothing
    db::migrate(&conn).unwrap();
    assert_eq!(libraries::list(&conn).unwrap().len(), 4);
}

#[test]
fn new_photos_are_filed_under_their_library() {
    let conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    libraries::open(&conn, r"D:\Photos\").unwrap();
    add_photo(&conn, "a", r"D:\Photos\2024\Summer\a.jpg");
    add_photo(&conn, "b", "d:/photos/b.jpg");
    add_photo(&conn, "c", r"D:\Photos2\c.jpg");
    assert_eq!(library_of(&conn, "a"), (Some(r"D:\Photos".into()), Some("2024/Summer/a.jpg".into())));
    assert_eq!(library_of(&conn, "b").1.as_deref(), Some("b.jpg"));
    assert_eq!(library_of(&conn, "c"), (None, None));
    // A move inside the library (or out of it) is followed by the trigger
    conn.execute(r"UPDATE photos SET current_path = 'D:\Photos\Sorted\a.jpg' WHERE hash = 'a'", []).unwrap();
    assert_eq!(library_of(&conn, "a").1.as_deref(), Some("Sorted/a.jpg"));
    conn.execute(r"UPDATE photos SET current_path = 'C:\Elsewhere\a.jpg' WHERE hash = 'a'", []).unwrap();
    assert_eq!(library_of(&conn, "a"), (None, None));
}

#[test]
fn opening_a_folder_views_or_takes_in_libraries() {
    let conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    let photos = libraries::open(&conn, r"D:\Media\Photos").unwrap();
    add_photo(&conn, "a", r"D:\Media\Photos\a.jpg");
    add_photo(&conn, "v", r"D:\Media\Videos\v.mp4");
    // A folder inside a library is a view of it
    assert_eq!(libraries::open(&conn, r"D:\Media\Photos\2024").unwrap(), photos);
    assert_eq!(libraries::open(&conn, "D:/media/photos/").unwrap(), photos);
    assert_eq!(libraries::list(&conn).unwrap().len(), 1);
    // The parent folder becomes the library and takes the inner one in
    let media = libraries::open(&conn, r"D:\Media").unwrap();
    let all = libraries::list(&conn).unwrap();
    assert_eq!(all, vec![libraries::Library { id: media, root: r"D:\Media".into(), name: String::new(), photos: 2, missing: true }]);
    assert_eq!(library_of(&conn, "a").1.as_deref(), Some("Photos/a.jpg"));
    assert_eq!(library_of(&conn, "v").1.as_deref(), Some("Videos/v.mp4"));
}

#[test]
fn a_relocated_library_takes_its_photos_along() {
    let mut conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    let id = libraries::open(&conn, r"D:\Photos").unwrap();
    add_photo(&conn, "a", r"D:\Photos\2024\a.jpg");
    add_photo(&conn, "x", r"C:\Other\x.jpg");
    assert_eq!(libraries::relocate(&mut conn, id, "/photos").unwrap(), 1);
    let path: String = conn.query_row("SELECT current_path FROM photos WHERE hash = 'a'", [], |r| r.get(0)).unwrap();
    assert_eq!(path, "/photos/2024/a.jpg");
    assert_eq!(library_of(&conn, "a"), (Some("/photos".into()), Some("2024/a.jpg".into())));
    assert_eq!(libraries::relocate(&mut conn, id, r"E:\Photos").unwrap(), 1);
    let path: String = conn.query_row("SELECT current_path FROM photos WHERE hash = 'a'", [], |r| r.get(0)).unwrap();
    assert_eq!(path, r"E:\Photos\2024\a.jpg");
    let other: String = conn.query_row("SELECT current_path FROM photos WHERE hash = 'x'", [], |r| r.get(0)).unwrap();
    assert_eq!(other, r"C:\Other\x.jpg");
}

#[test]
fn a_restore_moves_library_roots_with_the_photos() {
    let mut conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    libraries::open(&conn, r"D:\Photos").unwrap();
    add_photo(&conn, "a", r"D:\Photos\2024\a.jpg");
    let remaps = vec![(r"D:\Photos".to_string(), r"F:\Restored\Photos".to_string())];
    assert_eq!(crate::backup::rewrite_paths(&mut conn, &remaps).unwrap(), 1);
    assert_eq!(library_of(&conn, "a"), (Some(r"F:\Restored\Photos".into()), Some("2024/a.jpg".into())));
}

#[test]
fn an_export_zip_holds_jpegs_or_the_originals() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_export_zip_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(library.join("Trip")).unwrap();
    // Two photos with the same name in different folders, and a PNG that exports as a JPEG
    for (i, path) in [library.join("a.png"), library.join("Trip").join("a.png")].iter().enumerate() {
        image::RgbImage::from_fn(640, 480, |x, y| image::Rgb([(x % 255) as u8, (y % 255) as u8, (i * 90) as u8])).save(path).unwrap();
    }
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let photos = rt.block_on(scan::scan_folder(host.clone(), library.to_string_lossy().to_string(), None)).unwrap();
    let hashes: Vec<String> = photos.iter().map(|p| p.hash.clone()).collect();
    let options = export::ExportOptions {
        hashes: hashes.clone(),
        dest_dir: String::new(),
        long_edge: 200,
        quality: 85,
        strip_gps: true,
        fetched: vec![],
    };
    let names = |zip: &std::path::Path| -> Vec<(String, Vec<u8>)> {
        let mut archive = zip::ZipArchive::new(fs::File::open(zip).unwrap()).unwrap();
        let mut out: Vec<(String, Vec<u8>)> = (0..archive.len())
            .map(|i| {
                let mut entry = archive.by_index(i).unwrap();
                let mut bytes = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut bytes).unwrap();
                (entry.name().unwrap().to_string(), bytes)
            })
            .collect();
        out.sort();
        out
    };

    // JPEGs, resized, with names that don't clash; the work folder is gone afterwards
    let jpegs = base.join("jpegs.zip");
    let result = export::export_zip(&*host, &options, false, &jpegs).unwrap();
    assert_eq!((result.exported, result.failures.len()), (2, 0));
    let entries = names(&jpegs);
    assert_eq!(entries.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), vec!["a.jpg", "a_2.jpg"]);
    let img = image::load_from_memory(&entries[0].1).unwrap();
    assert_eq!((img.width(), img.height()), (200, 150));
    assert!(!jpegs.with_extension("parts").exists());

    // The originals as they are
    let originals = base.join("originals.zip");
    let result = export::export_zip(&*host, &options, true, &originals).unwrap();
    assert_eq!(result.exported, 2);
    let entries = names(&originals);
    assert_eq!(entries.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), vec!["a.png", "a_2.png"]);
    let on_disk = [fs::read(library.join("a.png")).unwrap(), fs::read(library.join("Trip").join("a.png")).unwrap()];
    assert!(entries.iter().all(|(_, bytes)| on_disk.contains(bytes)));
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn a_backup_names_its_folders_from_the_libraries_table() {
    // A library deeper than the backup's own grouping (two levels below the drive), not in the window's list
    if !cfg!(windows) {
        return;
    }
    let conn = Connection::open_in_memory().unwrap();
    db::migrate(&conn).unwrap();
    libraries::open(&conn, r"D:\Media\Family\Phone\Camera").unwrap();
    add_photo(&conn, "a", r"D:\Media\Family\Phone\Camera\2024\a.jpg");
    add_photo(&conn, "b", r"D:\Media\Family\Phone\Camera\b.jpg");
    let manifest = crate::backup::build_manifest(&conn, &[], std::path::Path::new(r"C:\AppData"), 0).unwrap();
    let roots: Vec<(String, usize)> = manifest.roots.iter().map(|r| (r.path.clone(), r.photos)).collect();
    assert_eq!(roots, vec![(r"D:\Media\Family\Phone\Camera".to_string(), 2)]);
}

#[test]
fn library_roots_have_one_spelling() {
    if cfg!(windows) {
        assert_eq!(libraries::normalize_root("C:/LuminaTest/Library/"), r"C:\LuminaTest\Library");
        assert_eq!(libraries::normalize_root(r" D:\ "), r"D:\");
        assert_eq!(libraries::normalize_root("D:"), r"D:\");
    }
    assert_eq!(libraries::normalize_root("/"), "/");
}

// Runs the libraries migration on a copy of a real library database and checks that nothing else changed.
//   set LUMINA_DB_COPY=<copy of library.db>   cargo test --lib migrate_db_copy -- --ignored --nocapture
// Never point it at the live database: it migrates the file it is given.
#[test]
#[ignore]
fn migrate_db_copy() {
    let path = std::env::var("LUMINA_DB_COPY").expect("LUMINA_DB_COPY");
    let conn = Connection::open(&path).unwrap();
    let counts = |conn: &Connection| -> Vec<(&'static str, i64)> {
        [
            ("photos", "SELECT COUNT(*) FROM photos"),
            ("rated", "SELECT COUNT(*) FROM photos WHERE rating > 0"),
            ("flagged", "SELECT COUNT(*) FROM photos WHERE flag IS NOT NULL"),
            ("staged", "SELECT COUNT(*) FROM photos WHERE staged_target IS NOT NULL"),
            ("tags", "SELECT COUNT(*) FROM photo_tags"),
            ("people", "SELECT COUNT(*) FROM people"),
            ("photo_people", "SELECT COUNT(*) FROM photo_people"),
            ("faces", "SELECT COUNT(*) FROM photo_faces"),
            ("named faces", "SELECT COUNT(*) FROM photo_faces WHERE person_name IS NOT NULL"),
            ("rejections", "SELECT COUNT(*) FROM face_rejections"),
            ("albums", "SELECT COUNT(*) FROM albums"),
            ("album photos", "SELECT COUNT(*) FROM album_photos"),
            ("clip", "SELECT COUNT(*) FROM photo_clip"),
            ("paths", "SELECT COUNT(DISTINCT current_path) FROM photos"),
            ("path checksum", "SELECT SUM(length(current_path)) FROM photos"),
        ]
        .into_iter()
        .map(|(name, sql)| (name, conn.query_row(sql, [], |r| r.get(0)).unwrap_or(-1)))
        .collect()
    };
    let before = counts(&conn);
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    let started = Instant::now();
    db::migrate(&conn).unwrap();
    eprintln!("migrated from version {version} in {} ms", started.elapsed().as_millis());
    let after = counts(&conn);
    for (b, a) in before.iter().zip(&after) {
        eprintln!("{:>14}: {:>8} -> {:>8}", b.0, b.1, a.1);
    }
    assert_eq!(before, after);
    for l in libraries::list(&conn).unwrap() {
        eprintln!("library {:>3}: {:>7} photos  {}", l.id, l.photos, l.root);
    }
    let unfiled: i64 = conn.query_row("SELECT COUNT(*) FROM photos WHERE library_id IS NULL", [], |r| r.get(0)).unwrap();
    eprintln!("not in a library: {unfiled}");
    // Every filed photo's full path is its library root plus its relative path
    let mismatched: i64 = conn
        .query_row(
            r"SELECT COUNT(*) FROM photos p JOIN libraries l ON l.id = p.library_id
             WHERE lower(replace(p.current_path, '\', '/')) != lower(rtrim(replace(l.root, '\', '/'), '/') || '/' || p.rel_path)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mismatched, 0);
}

// The ffmpeg frame grabber (Linux) against Media Foundation (Windows) on the same videos: same length, size
// and number of frames. The frames themselves are only reported: Media Foundation lands near the position,
// ffmpeg exactly on it, which in a fast-cut video can be another shot (see ffmpeg_frames_side_by_side).
//   set LUMINA_DIAG_DIR=<folder with videos>  set LUMINA_FFMPEG_EXE=<ffmpeg.exe>
//   cargo test --lib ffmpeg_frames_match_media_foundation -- --ignored --nocapture
#[cfg(windows)]
#[test]
#[ignore]
fn ffmpeg_frames_match_media_foundation() {
    let dir = std::env::var("LUMINA_DIAG_DIR").expect("LUMINA_DIAG_DIR");
    let ffmpeg = PathBuf::from(std::env::var("LUMINA_FFMPEG_EXE").expect("LUMINA_FFMPEG_EXE"));
    let videos: Vec<PathBuf> = WalkDir::new(&dir)
        .into_iter()
        .flatten()
        .map(|e| e.into_path())
        .filter(|p| video_meta::is_video_path(p))
        .collect();
    assert!(!videos.is_empty());
    for v in videos {
        let name = v.file_name().unwrap().to_string_lossy().to_string();
        let started = Instant::now();
        let mf = video_frames::grab_frames(&v, 0);
        let mf_ms = started.elapsed().as_millis();
        let started = Instant::now();
        let ff = video_frames::ff::grab(&ffmpeg, &v);
        let ff_ms = started.elapsed().as_millis();
        let (Some(mf), Some((frames, duration_ms, size))) = (mf, ff) else {
            panic!("{name}: a grabber failed");
        };
        let diff = |a: &DynamicImage, b: &DynamicImage| -> f64 {
            let (a, b) = (a.thumbnail_exact(32, 32).to_luma8(), b.thumbnail_exact(32, 32).to_luma8());
            a.pixels().zip(b.pixels()).map(|(x, y)| (x.0[0] as f64 - y.0[0] as f64).abs()).sum::<f64>() / 1024.0
        };
        let diffs: Vec<f64> = mf.frames.iter().zip(&frames).map(|(a, b)| diff(a, b)).collect();
        eprintln!(
            "{name}: MF {}x{} {} ms {} frames ({mf_ms} ms) | ffmpeg {}x{} {} ms {} frames ({ff_ms} ms) | luma diff {:?}",
            mf.width, mf.height, mf.duration_ms, mf.frames.len(), size.0, size.1, duration_ms, frames.len(),
            diffs.iter().map(|d| d.round()).collect::<Vec<_>>()
        );
        assert_eq!((mf.width, mf.height), size, "{name}: size");
        assert!(mf.duration_ms.abs_diff(duration_ms) < 1000, "{name}: length");
        assert_eq!(mf.frames.len(), frames.len(), "{name}: frames");
        assert_eq!(mf.frames[0].dimensions(), frames[0].dimensions(), "{name}: frame size");
    }
}

// Writes each grabber's frames of LUMINA_DIAG_FILE side by side into LUMINA_DIAG_OUT (a PNG), to compare by eye
#[cfg(windows)]
#[test]
#[ignore]
fn ffmpeg_frames_side_by_side() {
    let file = PathBuf::from(std::env::var("LUMINA_DIAG_FILE").expect("LUMINA_DIAG_FILE"));
    let ffmpeg = PathBuf::from(std::env::var("LUMINA_FFMPEG_EXE").expect("LUMINA_FFMPEG_EXE"));
    let out = std::env::var("LUMINA_DIAG_OUT").expect("LUMINA_DIAG_OUT");
    let mf = video_frames::grab_frames(&file, 0).unwrap().frames;
    let (ff, _, _) = video_frames::ff::grab(&ffmpeg, &file).unwrap();
    let (w, h) = (320u32, 180u32);
    let mut sheet = image::RgbImage::new(w * mf.len() as u32, h * 2);
    for (row, frames) in [&mf, &ff].into_iter().enumerate() {
        for (i, f) in frames.iter().enumerate() {
            image::imageops::overlay(&mut sheet, &f.thumbnail_exact(w, h).to_rgb8(), (i as u32 * w) as i64, (row as u32 * h) as i64);
        }
    }
    sheet.save(out).unwrap();
}

// HEIC through ffmpeg (Linux) against WIC (Windows): same size and orientation, near-identical pixels.
//   set LUMINA_DIAG_FILE=<a .heic>  set LUMINA_FFMPEG_EXE=<ffmpeg.exe>
#[cfg(windows)]
#[test]
#[ignore]
fn ffmpeg_heic_matches_wic() {
    let file = PathBuf::from(std::env::var("LUMINA_DIAG_FILE").expect("LUMINA_DIAG_FILE"));
    let ffmpeg = PathBuf::from(std::env::var("LUMINA_FFMPEG_EXE").expect("LUMINA_FFMPEG_EXE"));
    let started = Instant::now();
    let (wic, orientation) = decode::decode_via_windows_wic(&file, 1920).expect("WIC (HEIF/HEVC extensions installed?)");
    let wic_ms = started.elapsed().as_millis();
    let started = Instant::now();
    let ff = decode::decode_with_ffmpeg(&ffmpeg, &file, 1920).expect("ffmpeg");
    let ff_ms = started.elapsed().as_millis();
    let diff = {
        let (a, b) = (wic.thumbnail_exact(64, 64).to_luma8(), ff.thumbnail_exact(64, 64).to_luma8());
        a.pixels().zip(b.pixels()).map(|(x, y)| (x.0[0] as f64 - y.0[0] as f64).abs()).sum::<f64>() / 4096.0
    };
    eprintln!("WIC {:?} orientation {orientation} ({wic_ms} ms) | ffmpeg {:?} ({ff_ms} ms) | luma diff {diff:.1}", wic.dimensions(), ff.dimensions());
    assert_eq!(orientation, 1);
    assert_eq!(wic.dimensions(), ff.dimensions());
    assert!(diff < 4.0);
}

// An iPhone HEIC (a grid of tiles, often with an HDR gain map) through the system's ffmpeg: whole and the
// right shape, not the empty output a plain -vf gives on a grid.
//   LUMINA_DIAG_FILE=<an iPhone .heic>   (Linux: Windows decodes HEIC with WIC and has no system ffmpeg)
#[cfg(not(windows))]
#[test]
#[ignore]
fn ffmpeg_decodes_an_iphone_heic() {
    let file = PathBuf::from(std::env::var("LUMINA_DIAG_FILE").expect("LUMINA_DIAG_FILE"));
    let ffmpeg = crate::ffmpeg::system_ffmpeg().expect("ffmpeg on PATH");
    let img = decode::decode_with_ffmpeg(&ffmpeg, &file, 512).expect("ffmpeg decoded nothing");
    let (w, h) = img.dimensions();
    eprintln!("{} -> {w}x{h}", file.display());
    assert_eq!(w.max(h), 512);
    let luma = img.to_luma8();
    let mean = luma.pixels().map(|p| p.0[0] as f64).sum::<f64>() / (w * h) as f64;
    assert!(mean > 8.0, "the picture is black (mean luma {mean:.1})");
}

// ----------------- FOLDER WATCH -----------------

#[test]
fn reading_a_photo_is_not_a_change() {
    use notify_debouncer_full::notify::event::{AccessKind, AccessMode, CreateKind, EventKind, ModifyKind};
    assert!(!watch::is_change(&EventKind::Access(AccessKind::Open(AccessMode::Any))));
    assert!(!watch::is_change(&EventKind::Access(AccessKind::Close(AccessMode::Read))));
    // A copy that has finished writing, a new file, an edit: all changes
    assert!(watch::is_change(&EventKind::Access(AccessKind::Close(AccessMode::Write))));
    assert!(watch::is_change(&EventKind::Create(CreateKind::File)));
    assert!(watch::is_change(&EventKind::Modify(ModifyKind::Any)));
}

// The real watcher on a folder: reading its photo sends nothing (on Linux inotify reports every open), a
// photo copied in sends "library-files-changed". About 6 s: the watcher waits 2 s for quiet.
#[test]
fn watcher_ignores_reads_and_sees_a_new_photo() {
    use std::time::Duration;
    struct Events(Mutex<Vec<String>>);
    impl Host for Events {
        fn data_dir(&self) -> PathBuf {
            std::env::temp_dir()
        }
        fn emit_value(&self, event: &str, _payload: JsonValue) {
            self.0.lock().unwrap().push(event.to_string());
        }
    }
    let changes = |e: &Events| e.0.lock().unwrap().iter().filter(|n| *n == "library-files-changed").count();

    let dir = std::env::temp_dir().join(format!("lumina_watch_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let photo = dir.join("a.jpg");
    fs::write(&photo, b"not really a jpeg").unwrap();
    let events = Arc::new(Events(Mutex::new(Vec::new())));
    watch::watch_libraries(events.clone(), vec![dir.to_string_lossy().to_string()]).unwrap();
    std::thread::sleep(Duration::from_millis(300));

    for _ in 0..5 {
        let _ = fs::read(&photo).unwrap();
    }
    std::thread::sleep(Duration::from_millis(2800));
    assert_eq!(changes(&events), 0, "reading a photo was taken for a change");

    fs::write(dir.join("b.jpg"), b"not really a jpeg either").unwrap();
    std::thread::sleep(Duration::from_millis(2800));
    assert!(changes(&events) > 0, "a new photo was not noticed");

    // A folder of photos renamed: the event names only the folder
    fs::create_dir_all(dir.join("Trip")).unwrap();
    fs::write(dir.join("Trip").join("c.jpg"), b"x").unwrap();
    std::thread::sleep(Duration::from_millis(2800));
    let before = changes(&events);
    fs::rename(dir.join("Trip"), dir.join("Trip 2024")).unwrap();
    std::thread::sleep(Duration::from_millis(2800));
    assert!(changes(&events) > before, "a renamed folder was not noticed");

    // A folder that isn't there doesn't stop the others being watched
    let missing = dir.with_extension("missing");
    let err = watch::watch_libraries(events.clone(), vec![missing.to_string_lossy().to_string(), dir.to_string_lossy().to_string()]);
    assert!(err.is_err());
    std::thread::sleep(Duration::from_millis(300));
    let before = changes(&events);
    fs::write(dir.join("d.jpg"), b"y").unwrap();
    std::thread::sleep(Duration::from_millis(2800));
    assert!(changes(&events) > before, "the folder after a missing one wasn't watched");

    watch::watch_libraries(events, Vec::new()).unwrap();
    let _ = fs::remove_dir_all(&dir);
}

// ----------------- LISTING FROM THE DATABASE -----------------

// A host on a data folder of its own, without events
struct DirHost(PathBuf);
impl Host for DirHost {
    fn data_dir(&self) -> PathBuf {
        self.0.clone()
    }
    fn emit_value(&self, _event: &str, _payload: JsonValue) {}
}

// A scan supersedes any other one running (SCAN_GENERATION), so tests that scan take turns
static SCAN_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

// All photos checks several libraries at once: a scan of one doesn't stop another's (nor its thumbnail
// pass), a newer scan of the same library does, and opening a folder stops them all
#[test]
fn scans_of_two_libraries_run_side_by_side() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let photos = scan::begin_scan("/side-by-side/Photos", false);
    let phone = scan::begin_scan("/side-by-side/Old phone", false);
    assert!(!photos.superseded() && !phone.superseded());

    let photos_again = scan::begin_scan("/side-by-side/Photos/", false);
    assert!(photos.superseded(), "a newer scan of the same library");
    assert!(!phone.superseded() && !photos_again.superseded());
    let upload = scan::current_turn("/side-by-side/Old phone");
    assert!(!upload.superseded(), "work that joins a library's turn supersedes nothing");
    assert!(!phone.superseded());

    let opened = scan::begin_scan("/side-by-side/Elsewhere", true);
    assert!(photos_again.superseded() && phone.superseded() && upload.superseded());
    assert!(!opened.superseded());
}

// The server lists a library from the database (no walk): it must give the same photos as a scan
#[test]
fn listing_from_the_database_matches_a_scan() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_listing_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(library.join("Trip")).unwrap();
    for (i, path) in [library.join("a.jpg"), library.join("Trip").join("b.jpg"), library.join("Trip").join("c.png")].iter().enumerate() {
        let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 4) as u8, (y * 5) as u8, (i * 80) as u8]));
        img.save(path).unwrap();
    }
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    // The engine migrates once per process; this database is new
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    rt.block_on(scan::scan_folder(host.clone(), library.to_string_lossy().to_string(), None)).unwrap();
    // The scan's thumbnail pass writes dHashes as it goes: compare once it's done (a rescan then has them)
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let scanned = rt.block_on(scan::scan_folder(host.clone(), library.to_string_lossy().to_string(), None)).unwrap();
    let listed = scan::list_library_photos(&*host, &library.to_string_lossy()).unwrap();

    let comparable = |photos: &[PhotoItem]| -> Vec<JsonValue> {
        photos
            .iter()
            .map(|p| {
                let mut v = serde_json::to_value(p).unwrap();
                v.as_object_mut().unwrap().remove("thumb_ready");
                v
            })
            .collect()
    };
    assert_eq!(scanned.len(), 3);
    assert_eq!(comparable(&listed), comparable(&scanned));
    assert_eq!(listed.iter().map(|p| p.subfolder.as_str()).collect::<Vec<_>>(), vec!["Root", "Trip", "Trip"]);

    // A few photos by hash come back as the listing has them, in the order asked, and unknown hashes are left out
    let wanted = vec![listed[2].hash.clone(), "no-such-hash".to_string(), listed[0].hash.clone()];
    let by_hash = scan::photos_by_hash(&*host, &wanted).unwrap();
    // Duplicate groups belong to the whole library: photos fetched by hash come without them
    let ungrouped = |photos: &[PhotoItem]| -> Vec<JsonValue> {
        comparable(photos)
            .into_iter()
            .map(|mut v| {
                v.as_object_mut().unwrap().remove("duplicate_group");
                v
            })
            .collect()
    };
    assert_eq!(ungrouped(&by_hash), ungrouped(&[listed[2].clone(), listed[0].clone()]));
    assert!(scan::photos_by_hash(&*host, &[]).unwrap().is_empty());

    // A file deleted outside Lumina: neither a scan nor the listing shows it, though its row stays
    fs::remove_file(library.join("Trip").join("c.png")).unwrap();
    let rescanned = rt.block_on(scan::scan_folder(host.clone(), library.to_string_lossy().to_string(), None)).unwrap();
    let relisted = scan::list_library_photos(&*host, &library.to_string_lossy()).unwrap();
    assert_eq!(rescanned.len(), 2);
    assert_eq!(comparable(&relisted), comparable(&rescanned));
    // The library's count and the duplicate search leave it out as well
    let conn = open_global_db(&*host).unwrap();
    let library_id: i64 = conn.query_row("SELECT id FROM libraries", [], |r| r.get(0)).unwrap();
    assert_eq!(conn.query_row("SELECT COUNT(*) FROM photos", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    assert_eq!(libraries::present_photos(&conn, library_id).unwrap().len(), 2);
    let (_, read) = duplicates::find_duplicate_sets(&conn, Some(&library.to_string_lossy()), &data.join("thumbnails")).unwrap();
    assert_eq!(read, 2);
    drop(rt);
    let _ = fs::remove_dir_all(&base);
}

// An upload: one file put into a library is indexed on its own, a copy of a file the library has gets its
// own (salted) hash, and both are found again by content
#[test]
fn a_new_file_is_indexed_alone_and_found_by_content() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_new_file_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(library.join("uploads").join("anna")).unwrap();
    let img = image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 4) as u8, (y * 5) as u8, 9]));
    img.save(library.join("a.jpg")).unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let root = library.to_string_lossy().to_string();
    let scanned = rt.block_on(scan::scan_folder(host.clone(), root.clone(), None)).unwrap();
    let original = scanned[0].hash.clone();

    // A different photo, uploaded
    let other = image::RgbImage::from_fn(64, 48, |x, _| image::Rgb([200, (x * 3) as u8, 40]));
    let new_path = library.join("uploads").join("anna").join("b.jpg");
    other.save(&new_path).unwrap();
    let photo = scan::index_new_file(host.clone(), &root, &new_path).unwrap();
    assert_eq!(photo.name, "b.jpg");
    assert!(photo.subfolder.contains("anna"), "{}", photo.subfolder);
    assert_eq!(scan::list_library_photos(&*host, &root).unwrap().len(), 2);

    // A scan that finds nothing new moves no photo's revision
    let conn = open_global_db(&*host).unwrap();
    let rev = crate::revision::current(&conn).unwrap();
    rt.block_on(scan::scan_folder(host.clone(), root.clone(), None)).unwrap();
    assert_eq!(crate::revision::current(&conn).unwrap(), rev);
    assert_eq!(scan::library_rows(&conn, &root).unwrap(), 2);
    let hashes: Vec<String> = scan::list_library_photos(&*host, &root).unwrap().iter().map(|p| p.hash.clone()).collect();
    assert!(scan::library_photos_by_hash(&*host, &base.join("Elsewhere").to_string_lossy(), &hashes).unwrap().is_empty());

    // A kept list brought up to date is the list made anew, whatever happened in between
    // (thumbnails are made in a thread of their own, and a listing says whether each is there)
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let mut kept = crate::library_list::LibraryList::make(&*host, &root).unwrap();
    let same = |kept: &crate::library_list::LibraryList, what: &str| {
        let anew = scan::list_library_photos(&*host, &root).unwrap();
        assert_eq!(serde_json::to_value(kept.photos()).unwrap(), serde_json::to_value(&anew).unwrap(), "{what}");
    };
    let since = |rev: i64| crate::revision::changed_since(&conn, rev, 100).unwrap().unwrap();
    // A rating: that photo, nothing else
    let rev = crate::revision::current(&conn).unwrap();
    conn.execute("UPDATE photos SET rating = 4 WHERE hash = ?1", [&original]).unwrap();
    let followed = kept.follow(&*host, &since(rev), false, false).unwrap();
    assert_eq!((followed.touched.as_slice(), followed.moved.len(), followed.removed.len()), ([original.clone()].as_slice(), 0, 0));
    same(&kept, "a rating");
    // A photo that came, sorted in before the others ("0.jpg")
    let rev = crate::revision::current(&conn).unwrap();
    let third = library.join("0.jpg");
    image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([9, (x * 2) as u8, (y * 3) as u8])).save(&third).unwrap();
    let third = scan::index_new_file(host.clone(), &root, &third).unwrap().hash;
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let followed = kept.follow(&*host, &since(rev), false, false).unwrap();
    assert!(followed.touched.contains(&third) && followed.removed.is_empty());
    assert_eq!(kept.photos()[0].hash, third);
    same(&kept, "a photo that came");
    // A file a scan no longer finds: its row stays, the list drops it
    fs::remove_file(library.join("0.jpg")).unwrap();
    let followed = kept.follow(&*host, &[third.clone()], false, false).unwrap();
    assert_eq!(followed.removed, vec![third.clone()]);
    same(&kept, "a file that went");
    // A row that went, which only the count of rows shows
    conn.execute("DELETE FROM photos WHERE hash = ?1", [&photo.hash]).unwrap();
    let followed = kept.follow(&*host, &[], true, false).unwrap();
    assert_eq!(followed.removed, vec![photo.hash.clone()]);
    same(&kept, "a row that went");
    // Nothing happened
    assert_eq!(kept.follow(&*host, &[], true, true).unwrap(), Default::default());
    drop(conn);

    // The same photo again: its own row, found by the original's content hash
    let copy = library.join("uploads").join("anna").join("a.jpg");
    fs::copy(library.join("a.jpg"), &copy).unwrap();
    let copied = scan::index_new_file(host.clone(), &root, &copy).unwrap();
    assert_ne!(copied.hash, original, "a second copy gets a path-salted hash");
    let conn = open_global_db(&*host).unwrap();
    let size = fs::metadata(&copy).unwrap().len();
    assert_eq!(scan::find_by_content(&conn, &original, size).unwrap(), Some(original.clone()));
    fs::remove_file(library.join("a.jpg")).unwrap();
    conn.execute("DELETE FROM photos WHERE hash = ?1", [&original]).unwrap();
    assert_eq!(scan::find_by_content(&conn, &original, size).unwrap(), Some(copied.hash.clone()), "the salted copy counts as present");
    assert_eq!(scan::find_by_content(&conn, "0000000000000000", size).unwrap(), None);
    assert!(scan::index_new_file(host.clone(), &root, &library.join("notes.txt")).is_err());
    drop(rt);
    // The thumbnail pass for the new files runs in a thread of its own
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // A row outlives its file: the server holds the photo only while the file is there. With the whole folder
    // gone the disk may not be connected, and nothing is asked for again.
    assert!(scan::holds_file(&conn, &original, size).unwrap());
    fs::remove_file(&copy).unwrap();
    assert!(scan::find_by_content(&conn, &original, size).unwrap().is_some());
    assert!(!scan::holds_file(&conn, &original, size).unwrap(), "a row without its file must be uploaded again");
    fs::remove_dir_all(library.join("uploads")).unwrap();
    assert!(scan::holds_file(&conn, &original, size).unwrap());
    drop(conn);
    let _ = fs::remove_dir_all(&base);
}

// A host that keeps the events it is sent
struct RecordingHost(PathBuf, std::sync::Mutex<Vec<(String, JsonValue)>>);
impl Host for RecordingHost {
    fn data_dir(&self) -> PathBuf {
        self.0.clone()
    }
    fn emit_value(&self, event: &str, payload: JsonValue) {
        self.1.lock().unwrap().push((event.to_string(), payload));
    }
}

// A large folder gets its thumbnails part by part (one feed of the parts the scan saves): every photo ends up
// with its thumbnail and dHash, the progress never says "done" before the last one, and the duplicate groups
// go out once, at the end
#[test]
fn a_large_folder_gets_its_thumbnails_part_by_part() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_feed_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(&library).unwrap();
    let count = 1250u32;
    for i in 0..count {
        let img = image::RgbImage::from_fn(24, 16, |x, y| image::Rgb([(i % 251) as u8, ((i / 251) * 40 + x) as u8, (y * 9 + x) as u8]));
        img.save(library.join(format!("p{i:04}.png"))).unwrap();
    }
    let recorder = Arc::new(RecordingHost(data.clone(), Default::default()));
    let host: SharedHost = recorder.clone();
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let scanned = rt.block_on(scan::scan_folder(host.clone(), library.to_string_lossy().to_string(), None)).unwrap();
    assert_eq!(scanned.len(), count as usize);
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let listed = scan::list_library_photos(&*host, &library.to_string_lossy()).unwrap();
    assert_eq!(listed.len(), count as usize);
    assert!(listed.iter().all(|p| p.thumb_ready && !p.dhash.is_empty()), "every photo has its thumbnail and dHash");

    let events = recorder.1.lock().unwrap();
    let indexed = events.iter().filter(|(e, _)| e == "library-indexed").count();
    assert_eq!(indexed, 2, "one per saved part");
    let batches: Vec<&JsonValue> = events.iter().filter(|(e, _)| e == "thumb-batch-ready").map(|(_, p)| p).collect();
    let (last, before) = batches.split_last().unwrap();
    assert_eq!((last["completed"].as_u64(), last["total"].as_u64()), (Some(count as u64), Some(count as u64)));
    assert!(last["duplicate_groups"].is_object());
    let mut previous = 0;
    for b in before {
        let (done, total) = (b["completed"].as_u64().unwrap(), b["total"].as_u64().unwrap());
        assert!(done < total, "not done before the last part: {done} of {total}");
        assert!(done >= previous, "counts go up across the parts");
        assert_eq!(b["duplicate_groups"].as_object().map(|o| o.len()), Some(0), "groups only at the end");
        previous = done;
    }
    drop(events);
    let _ = fs::remove_dir_all(&base);
}

// A photo whose EXIF date is its file time (Google Takeout and camera copies keep it) and whose name says
// another time looks like an old creation-time guess. It is read once more when an older version dated it,
// and then never again: such photos were read at every check (10,663 on one drive)
#[test]
fn a_photo_dated_by_its_file_time_is_not_read_at_every_check() {
    use little_exif::exif_tag::ExifTag;
    use little_exif::filetype::FileExtension;
    use little_exif::metadata::Metadata;
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_dated_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(&library).unwrap();

    // Taken (and last written) 15 June 2020; the name says 28 August 2017, 10:31:35
    let taken = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_592_222_400);
    let local = exif_meta::system_time_local_iso(taken);
    let mut jpeg = Vec::new();
    image::RgbImage::from_fn(32, 24, |x, y| image::Rgb([(x * 8) as u8, (y * 10) as u8, 90]))
        .write_to(&mut std::io::Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .unwrap();
    let mut md = Metadata::new();
    md.set_tag(ExifTag::DateTimeOriginal(local.replace('-', ":")));
    md.write_to_vec(&mut jpeg, FileExtension::JPEG).unwrap();
    let path = library.join("IMG_20170828_103135.jpg");
    fs::write(&path, &jpeg).unwrap();
    fs::File::options().write(true).open(&path).unwrap().set_modified(taken).unwrap();

    let recorder = Arc::new(RecordingHost(data.clone(), Default::default()));
    let host: SharedHost = recorder.clone();
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let root = library.to_string_lossy().to_string();
    // How many files the last scan read and saved again ("N new/changed" in its timing)
    let scan_rewrote = || -> usize {
        recorder.1.lock().unwrap().clear();
        let photos = rt.block_on(scan::scan_folder(host.clone(), root.clone(), None)).unwrap();
        assert_eq!(photos.len(), 1);
        while thumbs::thumbnail_passes_running() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let events = recorder.1.lock().unwrap();
        let details = events
            .iter()
            .find(|(e, p)| e == "perf-log" && p["label"] == "Folder index")
            .map(|(_, p)| p["details"].as_str().unwrap_or("").to_string())
            .unwrap();
        details.split(" new/changed").next().unwrap().trim().parse().unwrap()
    };
    let checked = || -> (i32, String) {
        open_global_db(&*host).unwrap().query_row("SELECT exif_checked, captured_at FROM photos", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    };

    assert_eq!(scan_rewrote(), 1, "new");
    assert_eq!(checked(), (scan::DATED, local.clone()), "dated by its EXIF, which is its file time");
    assert_eq!(scan_rewrote(), 0, "not read again");

    // As an older version left it: read once more, and then left alone
    open_global_db(&*host).unwrap().execute("UPDATE photos SET exif_checked = 1", []).unwrap();
    assert_eq!(scan_rewrote(), 1, "an older version's date is checked once");
    assert_eq!(checked().0, scan::DATED);
    assert_eq!(scan_rewrote(), 0);
    let _ = fs::remove_dir_all(&base);
}

// Diagnostic: what Lumina takes the drive of each folder in LUMINA_DRIVE_PATHS (";"-separated) to be, and how
// many readers it uses on it.
//   LUMINA_DRIVE_PATHS="/mnt/my-passport;/srv/lumina" cargo test -p lumina-core drive_kinds -- --ignored --nocapture
#[test]
#[ignore]
fn drive_kinds() {
    let paths = std::env::var("LUMINA_DRIVE_PATHS").unwrap_or_else(|_| ".".to_string());
    for p in paths.split(';').filter(|p| !p.is_empty()) {
        let (readers, kind) = index_io_threads(Path::new(p));
        println!("{p}: {kind}, {readers} readers");
    }
}

// How long the faces-to-check suggestions take on a copy of a real library (LUMINA_FACE_DB_DIR: a folder
// holding a library.db copy). Run with --release.
#[test]
#[ignore]
fn face_suggestions_timing() {
    let dir = PathBuf::from(std::env::var("LUMINA_FACE_DB_DIR").expect("LUMINA_FACE_DB_DIR"));
    let host = DirHost(dir);
    let conn = crate::db::open_global_db(&host).unwrap();
    let t = std::time::Instant::now();
    crate::face_engine::ensure_embedding_cache_loaded(&conn);
    eprintln!("embeddings loaded: {:?}", t.elapsed());
    for _ in 0..2 {
        let t = std::time::Instant::now();
        let s = crate::face_review::compute_face_suggestions(&host, &conn, None).unwrap();
        eprintln!("suggestions: {:?}, {} people, {} faces", t.elapsed(), s.len(), s.values().map(|l| l.len()).sum::<usize>());
    }
}

// The vectorisable dot product gives the plain sum's answer, also for lengths that aren't a multiple of 8
#[test]
fn dot_matches_the_plain_sum() {
    for n in [0usize, 1, 7, 8, 9, 512, 515] {
        let a: Vec<f32> = (0..n).map(|i| ((i * 37 % 101) as f32 - 50.0) / 50.0).collect();
        let b: Vec<f32> = (0..n).map(|i| ((i * 53 % 97) as f32 - 48.0) / 48.0).collect();
        let plain: f32 = a.iter().zip(&b).map(|(x, y)| x * y).sum();
        assert!((crate::face_match::dot(&a, &b) - plain).abs() < 1e-4, "n = {n}");
    }
}

// Export from All photos: a photo this computer has (by its row) and a server's photo whose original the app
// fetched (by its file and the values the window sent) both come out, the server's under its own name
#[test]
fn export_takes_fetched_server_photos_too() {
    let base = std::env::temp_dir().join(format!("lumina_export_fetched_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data, fetched, out) = (base.join("Library"), base.join("Data"), base.join("fetched"), base.join("Out"));
    for d in [&library, &fetched] {
        fs::create_dir_all(d).unwrap();
    }
    let img = image::RgbImage::from_pixel(64, 48, image::Rgb([200, 120, 40]));
    img.save(library.join("here.jpg")).unwrap();
    img.save(fetched.join("download.jpg")).unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    let conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    conn.execute("INSERT INTO photos (hash, current_path) VALUES ('here', ?1)", params![library.join("here.jpg").to_string_lossy()]).unwrap();
    drop(conn);
    let options = export::ExportOptions {
        hashes: vec!["here".into(), "not-here".into()],
        dest_dir: out.to_string_lossy().to_string(),
        long_edge: 0,
        quality: 85,
        strip_gps: true,
        fetched: vec![export::FetchedPhoto {
            path: fetched.join("download.jpg").to_string_lossy().to_string(),
            name: "IMG_0042.jpg".into(),
            captured_at: "2024:06:15 18:30:00".into(),
            ..Default::default()
        }],
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let result = rt.block_on(export::export_photos(host, options)).unwrap();
    assert_eq!(result.exported, 2);
    assert!(result.failures.is_empty());
    assert!(out.join("here.jpg").exists());
    assert!(out.join("IMG_0042.jpg").exists());
    let _ = fs::remove_dir_all(&base);
}

// A library folder renamed outside Lumina and opened again: its photos come back with their rating, flag, tags,
// people, a place set by hand and a planned move, in the scan's own list as well as in the database
#[test]
fn a_renamed_library_shows_its_values_at_once() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_renamed_library_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, renamed, data) = (base.join("Holiday"), base.join("Holiday 2024"), base.join("Data"));
    fs::create_dir_all(library.join("Day 1")).unwrap();
    let photo = library.join("Day 1").join("beach.jpg");
    image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 3) as u8, (y * 4) as u8, 90])).save(&photo).unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let first = rt.block_on(scan::scan_folder(host.clone(), library.to_string_lossy().to_string(), None)).unwrap();
    let hash = first[0].hash.clone();
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let conn = open_global_db(&*host).unwrap();
    conn.execute_batch(&format!(
        "UPDATE photos SET rating = 4, flag = 'pick', location = 'Knokke, BE', latitude = 51.35, longitude = 3.29,
                staged_target = 'Best' WHERE hash = '{hash}';
         INSERT INTO photo_tags (hash, tag) VALUES ('{hash}', 'sea');
         INSERT INTO people (name) VALUES ('Emma');
         INSERT INTO photo_people (hash, person_name) VALUES ('{hash}', 'Emma');"
    ))
    .unwrap();
    drop(conn);

    fs::rename(&library, &renamed).unwrap();
    let again = rt.block_on(scan::scan_folder(host.clone(), renamed.to_string_lossy().to_string(), None)).unwrap();
    while thumbs::thumbnail_passes_running() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(again.len(), 1);
    let p = &again[0];
    assert_eq!(p.hash, hash, "the moved file keeps its row");
    assert_eq!(p.rating, 4);
    assert_eq!(p.flag.as_deref(), Some("pick"));
    assert_eq!(p.tags, vec!["sea".to_string()]);
    assert_eq!(p.people, vec!["Emma".to_string()]);
    assert_eq!(p.location, "Knokke, BE");
    assert_eq!(p.latitude, Some(51.35));
    assert_eq!(p.staged_target.as_deref(), Some("Best"));
    // The database agrees: the next listing shows the same
    let listed = scan::list_library_photos(&*host, &renamed.to_string_lossy()).unwrap();
    assert_eq!(listed[0].rating, 4);
    assert_eq!(listed[0].location, "Knokke, BE");
    // One library, at its new place: the old one was recognised and moved, not left behind empty
    let libs = libraries::list(&open_global_db(&*host).unwrap()).unwrap();
    assert_eq!(libs.len(), 1);
    assert!(libs[0].root.ends_with("Holiday 2024"));
    assert!(!libs[0].missing);
    assert_eq!(libs[0].photos, 1);
    let _ = fs::remove_dir_all(&base);
}

// A library opened again at its new place before Lumina recognised it (two libraries now): Locate… merges the
// old one into the new one, and photos that weren't taken over yet follow
#[test]
fn locating_a_moved_library_merges_it_into_the_new_one() {
    let base = std::env::temp_dir().join(format!("lumina_merge_library_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let host: SharedHost = Arc::new(DirHost(base.join("Data")));
    let mut conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    let (old_root, new_root) = (base.join("Old"), base.join("New"));
    fs::create_dir_all(&new_root).unwrap();
    let old_id = libraries::open(&conn, &old_root.to_string_lossy()).unwrap();
    let new_id = libraries::open(&conn, &new_root.to_string_lossy()).unwrap();
    conn.execute(
        "INSERT INTO photos (hash, current_path, rating) VALUES ('a', ?1, 5), ('b', ?2, 3)",
        params![old_root.join("x").join("a.jpg").to_string_lossy(), new_root.join("b.jpg").to_string_lossy()],
    )
    .unwrap();
    assert_eq!(libraries::relocate_or_merge(&mut conn, old_id, &new_root.to_string_lossy()).unwrap(), 1);
    let libs = libraries::list(&conn).unwrap();
    assert_eq!(libs.iter().map(|l| l.id).collect::<Vec<_>>(), vec![new_id]);
    assert_eq!(libs[0].photos, 2);
    let (path, rating): (String, i32) =
        conn.query_row("SELECT current_path, rating FROM photos WHERE hash = 'a'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(PathBuf::from(path), new_root.join("x").join("a.jpg"));
    assert_eq!(rating, 5);
    let _ = fs::remove_dir_all(&base);
}

// A library copied to a new place and opened there while the original was still there, then the original deleted:
// the copy's photos take the original's ratings and tags (the copy's own rows were new and untouched)
#[test]
fn a_copied_library_takes_over_when_the_original_goes() {
    let _turn = SCAN_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let base = std::env::temp_dir().join(format!("lumina_copied_library_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (original, copy, data) = (base.join("Old drive").join("Photos"), base.join("New drive").join("Photos"), base.join("Data"));
    fs::create_dir_all(&original).unwrap();
    image::RgbImage::from_fn(64, 48, |x, y| image::Rgb([(x * 2) as u8, (y * 5) as u8, 40])).save(original.join("cat.jpg")).unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    db::migrate(&open_global_db(&*host).unwrap()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let scan = |root: &Path| rt.block_on(scan::scan_folder(host.clone(), root.to_string_lossy().to_string(), None)).unwrap();
    let wait = || {
        while thumbs::thumbnail_passes_running() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let hash = scan(&original)[0].hash.clone();
    wait();
    open_global_db(&*host)
        .unwrap()
        .execute_batch(&format!("UPDATE photos SET rating = 5 WHERE hash = '{hash}'; INSERT INTO photo_tags (hash, tag) VALUES ('{hash}', 'pet');"))
        .unwrap();

    fs::create_dir_all(&copy).unwrap();
    fs::copy(original.join("cat.jpg"), copy.join("cat.jpg")).unwrap();
    let seen = scan(&copy);
    wait();
    assert_ne!(seen[0].hash, hash, "while the original is there, the copy is a photo of its own");
    assert_eq!(seen[0].rating, 0);

    fs::remove_dir_all(base.join("Old drive")).unwrap();
    let again = scan(&copy);
    wait();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].hash, hash);
    assert_eq!(again[0].rating, 5);
    assert_eq!(again[0].tags, vec!["pet".to_string()]);
    let libs = libraries::list(&open_global_db(&*host).unwrap()).unwrap();
    assert_eq!(libs.len(), 1, "the old library went into the new one");
    let rows: i64 = open_global_db(&*host).unwrap().query_row("SELECT COUNT(*) FROM photos", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 1, "the copy's empty row gave way");
    let _ = fs::remove_dir_all(&base);
}

// Apply changes: photos go to their planned folders, a folder they all left goes too (an emptied parent as well,
// never the library), and a folder name that leads out of the library is refused
#[test]
fn applying_moves_tidies_emptied_folders_and_stays_inside_the_library() {
    let base = std::env::temp_dir().join(format!("lumina_apply_moves_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    let from = library.join("Import").join("Card 1");
    fs::create_dir_all(&from).unwrap();
    fs::create_dir_all(library.join("Kept")).unwrap();
    for name in ["a.jpg", "b.jpg"] {
        fs::write(from.join(name), name).unwrap();
    }
    fs::write(library.join("Kept").join("c.jpg"), "c").unwrap();
    fs::write(library.join("Kept").join("notes.txt"), "not a photo").unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    let conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    conn.execute(
        "INSERT INTO photos (hash, current_path, staged_target) VALUES ('a', ?1, 'Sorted'), ('b', ?2, 'Sorted'), ('c', ?3, '../Outside')",
        params![
            from.join("a.jpg").to_string_lossy(),
            from.join("b.jpg").to_string_lossy(),
            library.join("Kept").join("c.jpg").to_string_lossy()
        ],
    )
    .unwrap();
    drop(conn);
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let result = rt.block_on(files::commit_staged_operations(host.clone(), library.to_string_lossy().to_string(), Some(false))).unwrap();
    assert_eq!(result.moved, 2);
    assert_eq!(result.failures.len(), 1, "../Outside is refused");
    assert!(library.join("Sorted").join("a.jpg").exists() && library.join("Sorted").join("b.jpg").exists());
    assert!(!library.join("Import").exists(), "the emptied folder and its emptied parent went");
    assert!(library.join("Kept").join("c.jpg").exists() && !base.join("Outside").exists());
    assert!(library.exists());
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn renaming_a_folder_keeps_its_photos_values_and_empty_folders_are_listed() {
    let base = std::env::temp_dir().join(format!("lumina_folder_ops_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    let (library, data) = (base.join("Library"), base.join("Data"));
    fs::create_dir_all(library.join("Trip").join("Day 1")).unwrap();
    fs::create_dir_all(library.join("Empty").join("Inner")).unwrap();
    fs::create_dir_all(library.join("Full")).unwrap();
    fs::write(library.join("Trip").join("Day 1").join("a.jpg"), "a").unwrap();
    fs::write(library.join("Full").join("b.jpg"), "b").unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    let conn = open_global_db(&*host).unwrap();
    db::migrate(&conn).unwrap();
    libraries::open(&conn, &library.to_string_lossy()).unwrap();
    conn.execute(
        "INSERT INTO photos (hash, current_path, rating, staged_target) VALUES ('a', ?1, 4, NULL), ('b', ?2, 0, 'Trip/Day 1')",
        params![library.join("Trip").join("Day 1").join("a.jpg").to_string_lossy(), library.join("Full").join("b.jpg").to_string_lossy()],
    )
    .unwrap();
    drop(conn);
    let root = library.to_string_lossy().to_string();

    let listed = folders::list_library_folders(&root).unwrap();
    assert_eq!(listed, vec!["Empty", "Empty/Inner", "Full", "Trip", "Trip/Day 1"]);

    assert!(folders::rename_library_folder(&*host, &root, "Trip", "../Out").is_err());
    assert!(folders::rename_library_folder(&*host, &root, "Trip", "Trip/Inside").is_err());
    assert!(folders::rename_library_folder(&*host, &root, "Trip", "Full").is_err(), "a folder that exists is in the way");
    assert_eq!(folders::rename_library_folder(&*host, &root, "Trip", "2024/Italy").unwrap(), 1);
    let moved = library.join("2024").join("Italy").join("Day 1").join("a.jpg");
    assert!(moved.exists() && !library.join("Trip").exists());
    let conn = open_global_db(&*host).unwrap();
    let (path, rating, rel): (String, i64, String) = conn
        .query_row("SELECT current_path, rating, rel_path FROM photos WHERE hash = 'a'", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap();
    assert_eq!((path, rating, rel.as_str()), (moved.to_string_lossy().to_string(), 4, "2024/Italy/Day 1/a.jpg"));
    let staged: String = conn.query_row("SELECT staged_target FROM photos WHERE hash = 'b'", [], |r| r.get(0)).unwrap();
    assert_eq!(staged, "2024/Italy/Day 1", "a move staged into the folder follows it");

    assert!(folders::delete_empty_library_folder(&root, "Full").is_err(), "a folder with a photo stays");
    folders::delete_empty_library_folder(&root, "Empty").unwrap();
    assert!(!library.join("Empty").exists() && library.join("Full").join("b.jpg").exists());
    let _ = fs::remove_dir_all(&base);
}
// How long the things a server does for every window take on a large library (docs/plans/speed-and-reliability.md,
// phase 0). Builds a library of made-up rows and one-byte files, so it says nothing about decoding or models:
// only the database, the disk checks and the JSON.
//   cargo test -p lumina-core --lib timing_of_a_large_library -- --ignored --nocapture
// LUMINA_TIMING_PHOTOS sets the size (default 50000).
#[test]
#[ignore]
fn timing_of_a_large_library() {
    let photos: usize = std::env::var("LUMINA_TIMING_PHOTOS").ok().and_then(|v| v.parse().ok()).unwrap_or(50_000);
    let base = std::env::temp_dir().join(format!("lumina_timing_{}", std::process::id()));
    let (data, library) = (base.join("data"), base.join("library"));
    fs::create_dir_all(&data).unwrap();
    let host: SharedHost = Arc::new(DirHost(data.clone()));
    let root = library.to_string_lossy().to_string();
    let vector = |seed: usize| -> Vec<u8> {
        let mut v: Vec<f32> = (0..512).map(|i| (((seed * 31 + i * 17) % 1000) as f32 / 500.0) - 1.0).collect();
        let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
        v.iter_mut().for_each(|x| *x /= norm);
        face_engine::embedding_to_blob(&v)
    };
    let step = |label: &str, started: Instant| eprintln!("{:>9.1} ms  {label}", started.elapsed().as_secs_f64() * 1000.0);

    let t = Instant::now();
    {
        let mut conn = open_global_db(&*host).unwrap();
        db::migrate(&conn).unwrap();
        libraries::open(&conn, &root).unwrap();
        let tx = conn.transaction().unwrap();
        for n in 0..40 {
            tx.execute("INSERT INTO people (name) VALUES (?1)", params![format!("Person {n}")]).unwrap();
        }
        for i in 0..photos {
            let folder = library.join(format!("{}", 2000 + i % 25)).join(format!("{:02}", i % 12 + 1));
            if i < 300 {
                fs::create_dir_all(&folder).unwrap();
            }
            let path = folder.join(format!("IMG_{i:06}.jpg"));
            fs::write(&path, b"x").unwrap();
            let hash = format!("{i:016x}");
            tx.execute(
                "INSERT INTO photos (hash, current_path, subfolder, file_size, modified_time, width, height, ai_caption, captured_at, camera_model, dhash, exif_checked)
                 VALUES (?1, ?2, ?3, ?4, 1700000000, 4000, 3000, ?5, ?6, 'Pixel 9', ?7, 2)",
                params![
                    hash,
                    path.to_string_lossy(),
                    format!("{}/{:02}", 2000 + i % 25, i % 12 + 1),
                    1_000_000 + i as i64,
                    "A made-up caption of about the length the caption model writes for a photo of people outside.",
                    format!("{}-{:02}-{:02} 12:{:02}:00", 2000 + i % 25, i % 12 + 1, i % 28 + 1, i % 60),
                    format!("{:016x}", (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
                ],
            )
            .unwrap();
            for tag in ["outside", "people", "summer"] {
                tx.execute("INSERT INTO photo_tags (hash, tag) VALUES (?1, ?2)", params![hash, tag]).unwrap();
            }
            tx.execute("INSERT INTO photo_clip (hash, embedding, model) VALUES (?1, ?2, ?3)", params![hash, vector(i), clip::CLIP_MODEL_ID]).unwrap();
            for f in 0..2 {
                // Three faces in four have a name
                let name = ((i + f) % 4 != 0).then(|| format!("Person {}", (i + f * 7) % 40));
                tx.execute(
                    "INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding, embedding_blob, engine)
                     VALUES (?1, ?2, 0.2, 0.2, 0.1, 0.1, ?3, ?4, '[]', ?5, ?6)",
                    params![format!("{hash}_{f}"), hash, name, format!("faces/{hash}_{f}.jpg"), vector(i * 2 + f), face_engine::FACE_ENGINE_V2],
                )
                .unwrap();
                if let Some(name) = name {
                    tx.execute("INSERT OR IGNORE INTO photo_people (hash, person_name) VALUES (?1, ?2)", params![hash, name]).unwrap();
                }
            }
        }
        tx.commit().unwrap();
    }
    step(&format!("made a library of {photos} photos"), t);
    eprintln!("database: {:.0} MB", fs::metadata(data.join("library.db")).unwrap().len() as f64 / 1e6);

    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    for round in ["first", "again"] {
        eprintln!("--- {round}");
        let conn = open_global_db(&*host).unwrap();
        let prefix = make_folder_prefix(Some(&root));

        let t = Instant::now();
        let listed = scan::list_library_photos(&*host, &root).unwrap();
        step(&format!("list_library_photos ({} photos): what opening a library costs the server", listed.len()), t);

        let t = Instant::now();
        let index = scan::load_library_index(&conn, &prefix).unwrap();
        step("  of which: the four queries (load_library_index)", t);
        let t = Instant::now();
        let there = index.cache.keys().filter(|p| Path::new(p.as_str()).exists()).count();
        step(&format!("  of which: is each file there ({there})"), t);
        let t = Instant::now();
        let hashes: Vec<String> = listed.iter().map(|p| p.hash.clone()).collect();
        let vectors = clip::clip_vectors(&conn, &hashes);
        step(&format!("  of which: copying {} smart search vectors", vectors.len()), t);
        let t = Instant::now();
        let mut again = listed.clone();
        scan::assign_duplicate_groups(&mut again, &vectors);
        step("  of which: duplicate groups", t);

        let t = Instant::now();
        let value = serde_json::to_value(&listed).unwrap();
        step("the answer as a JSON tree (rpc.rs answer)", t);
        let t = Instant::now();
        let text = serde_json::to_string(&value).unwrap();
        step(&format!("the tree as text ({:.0} MB)", text.len() as f64 / 1e6), t);
        let t = Instant::now();
        let direct = serde_json::to_string(&listed).unwrap();
        step(&format!("the answer as text directly ({:.0} MB)", direct.len() as f64 / 1e6), t);

        let t = Instant::now();
        let library = libraries::list(&conn).unwrap().remove(0);
        let present = libraries::present_photos(&conn, library.id).unwrap().len();
        step(&format!("list_libraries: counting the files that are there ({present})"), t);
        let t = Instant::now();
        let people = rt.block_on(people::get_people(host.clone(), Some(root.clone()))).unwrap();
        step(&format!("get_people ({})", people.len()), t);
        let t = Instant::now();
        for i in 0..100 {
            assert!(scan::find_by_content(&conn, &format!("f{i:015x}"), 999).unwrap().is_none());
        }
        step("upload check: 100 photos the server doesn't have", t);
        // What a kept list does after a change: which photos have a newer revision, and those read again
        let rev = crate::revision::current(&conn).unwrap();
        let t = Instant::now();
        conn.execute("UPDATE photos SET rating = (rating + 1) % 5 WHERE hash IN (SELECT hash FROM photos LIMIT 20)", []).unwrap();
        step("20 photos rated (with their revisions)", t);
        let t = Instant::now();
        let rows = scan::library_rows(&conn, &root).unwrap();
        step(&format!("after a change: counting the library's rows ({rows})"), t);
        let t = Instant::now();
        let changed = crate::revision::changed_since(&conn, rev, 5000).unwrap().unwrap();
        let again = scan::library_photos_by_hash(&*host, &root, &changed).unwrap();
        step(&format!("after a change: the changed photos found and read again ({} of {})", again.len(), changed.len()), t);
        // A kept list (library_list.rs): the same change, files that went, and a photo that went
        let mut kept = crate::library_list::LibraryList::make(&*host, &root).unwrap();
        let t = Instant::now();
        let followed = kept.follow(&*host, &changed, false, false).unwrap();
        step(&format!("kept list: 20 rated photos followed ({} touched)", followed.touched.len()), t);
        let t = Instant::now();
        let missing = kept.missing_files();
        step(&format!("kept list: looking at the folders for files that went ({})", missing.len()), t);
        let t = Instant::now();
        let followed = kept.follow(&*host, &[], false, true).unwrap();
        step(&format!("kept list: the links worked out again ({} touched)", followed.touched.len()), t);
        let (gone, path): (String, String) = conn.query_row("SELECT hash, current_path FROM photos LIMIT 1 OFFSET 777", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        conn.execute("DELETE FROM photos WHERE hash = ?1", [&gone]).unwrap();
        let t = Instant::now();
        let followed = kept.follow(&*host, &[], true, false).unwrap();
        step(&format!("kept list: a photo that went ({} removed, {} touched)", followed.removed.len(), followed.touched.len()), t);
        conn.execute("INSERT INTO photos (hash, current_path, captured_at) VALUES (?1, ?2, '2020-01-01 10:00:00')", [&gone, &path]).unwrap();
        let t = Instant::now();
        let followed = kept.follow(&*host, &[gone.clone()], false, false).unwrap();
        step(&format!("kept list: a photo that came ({} touched)", followed.touched.len()), t);
        let t = Instant::now();
        let suggestions = face_review::compute_face_suggestions(&*host, &conn, Some(&root)).unwrap();
        step(&format!("face suggestions for every person ({} people with some)", suggestions.len()), t);
        let t = Instant::now();
        for _ in 0..300 {
            let c = open_global_db(&*host).unwrap();
            let _: i64 = c.query_row("SELECT COUNT(*) FROM libraries", [], |r| r.get(0)).unwrap();
        }
        step("300 connections opened for one small query each (a screen of thumbnails)", t);
    }
    drop(rt);
    let _ = fs::remove_dir_all(&base);
}

// Auto-matching names the faces whose suggestion clears the percentage, notes that it did and when, and leaves
// the rest for the review; a name given by hand has a date and no "auto"; Confirmed scores each face against
// the person's other faces
#[test]
fn auto_matching_names_what_clears_the_bar_and_notes_when() {
    let base = std::env::temp_dir().join(format!("lumina_auto_match_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).unwrap();
    let host: SharedHost = Arc::new(DirHost(base.clone()));
    let conn = open_global_db(&*host).unwrap();
    // A face near axis `main`, nudged along `side`; ids are this test's own (the vectors cache is shared)
    let vector = |main: usize, side: usize, by: f32| {
        let mut v = vec![0.0f32; 512];
        v[main] = 1.0;
        v[side] = by;
        let n = (1.0 + by * by).sqrt();
        v.iter().map(|x| x / n).collect::<Vec<f32>>()
    };
    let faces = [
        ("am_a1", "Anna", vector(0, 5, 0.1)),
        ("am_a2", "Anna", vector(0, 6, 0.1)),
        ("am_b1", "Bob", vector(1, 9, 0.1)),
        ("am_b2", "Bob", vector(1, 11, 0.1)),
        ("am_c1", "", vector(0, 7, 0.1)),
        ("am_c2", "", vector(0, 8, 0.8)),
        ("am_c3", "", vector(1, 10, 0.1)),
    ];
    for (i, (id, name, v)) in faces.iter().enumerate() {
        let hash = format!("am_photo{i}");
        conn.execute("INSERT INTO photos (hash, current_path, captured_at) VALUES (?1, ?2, '2024-05-0' || ?3)", params![hash, format!("/am/{hash}.jpg"), i + 1]).unwrap();
        conn.execute(
            "INSERT INTO photo_faces (face_id, hash, bbox_x, bbox_y, bbox_w, bbox_h, person_name, face_thumb, embedding, embedding_blob, engine)
             VALUES (?1, ?2, 0, 0, 1, 1, NULLIF(?3, ''), '', '[]', ?4, ?5)",
            params![id, hash, name, crate::face_engine::embedding_to_blob(v), FACE_ENGINE_V2],
        )
        .unwrap();
        if !name.is_empty() {
            conn.execute("INSERT OR IGNORE INTO photo_people (hash, person_name) VALUES (?1, ?2)", params![hash, name]).unwrap();
        }
        FACE_EMBEDDING_CACHE.lock().unwrap().insert(id.to_string(), v.clone());
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let named = |id: &str| -> (Option<String>, Option<i64>, Option<String>) {
        conn.query_row("SELECT person_name, matched_at, matched_by FROM photo_faces WHERE face_id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
    };

    let at_90 = rt.block_on(face_review::count_auto_matches(host.clone(), 90.0, None)).unwrap();
    assert_eq!((at_90.faces, at_90.people.get("Anna"), at_90.people.get("Bob")), (2, Some(&1), Some(&1)));
    assert_eq!(rt.block_on(face_review::count_auto_matches(host.clone(), 70.0, None)).unwrap().faces, 3);
    assert!(rt.block_on(face_review::count_auto_matches(host.clone(), 50.0, None)).is_err(), "too low to name without asking");

    let matched = rt.block_on(face_review::auto_match_faces(host.clone(), 90.0, None)).unwrap();
    assert_eq!(matched.faces, 2);
    assert_eq!(matched.hashes, vec!["am_photo4".to_string(), "am_photo6".to_string()]);
    let (name, at, by) = named("am_c1");
    assert_eq!((name.as_deref(), at.is_some(), by.as_deref()), (Some("Anna"), true, Some("auto")));
    assert_eq!(named("am_c3").0.as_deref(), Some("Bob"));
    assert_eq!(named("am_c2"), (None, None, None), "below the bar: left for the review");

    // By hand: dated, not "auto"; named again the same, it keeps its date; unnamed, both go
    rt.block_on(face_review::assign_faces_to_person_batch(host.clone(), vec!["am_c2".into()], "Anna".into())).unwrap();
    let (name, at, by) = named("am_c2");
    assert_eq!((name.as_deref(), at.is_some(), by), (Some("Anna"), true, None));
    conn.execute("UPDATE photo_faces SET matched_at = 1 WHERE face_id = 'am_c1'", []).unwrap();
    rt.block_on(face_review::assign_faces_to_person_batch(host.clone(), vec!["am_c1".into()], "anna".into())).unwrap();
    assert_eq!(named("am_c1").1, Some(1), "the same name again keeps its date");
    rt.block_on(face_review::unassign_faces_batch(host.clone(), vec!["am_c1".into()], "Anna".into())).unwrap();
    assert_eq!(named("am_c1"), (None, None, None));

    // Confirmed: each face scored against the others, the close ones above the far one, none a perfect 100
    let confirmed = rt.block_on(face_review::get_confirmed_faces_for_person(host.clone(), "Anna".into())).unwrap();
    let score = |id: &str| confirmed.iter().find(|c| c.face_id == id).unwrap().similarity;
    assert_eq!(confirmed.len(), 3);
    assert!(score("am_a1") > score("am_c2") && score("am_a1") < 100.0, "{confirmed:?}", confirmed = confirmed.iter().map(|c| (c.face_id.clone(), c.similarity)).collect::<Vec<_>>());
    assert_eq!(confirmed.iter().find(|c| c.face_id == "am_a1").unwrap().captured_at, "2024-05-01");

    // The setting: off by default, kept in the data folder, and never below the floor
    assert_eq!(face_review::matching_settings(&*host).auto_match, None);
    face_review::save_matching_settings(&*host, face_review::MatchingSettings { auto_match: Some(85.0) }).unwrap();
    assert_eq!(face_review::matching_settings(&*host).auto_match, Some(85.0));
    assert!(face_review::save_matching_settings(&*host, face_review::MatchingSettings { auto_match: Some(40.0) }).is_err());

    {
        let mut cache = FACE_EMBEDDING_CACHE.lock().unwrap();
        for (id, _, _) in &faces {
            cache.remove(*id);
        }
    }
    drop(conn);
    drop(rt);
    let _ = fs::remove_dir_all(&base);
}
