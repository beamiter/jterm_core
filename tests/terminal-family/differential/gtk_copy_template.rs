//! Standalone bridge around verbatim production GTK copy functions.
//! The Python builder replaces only the three SOURCE markers and initializer.
//! Frame-to-display projection below is a test adapter, not a GTK renderer run.
use std::io::{self, Read};

/* SOURCE_COPY_ROW */

/* SOURCE_LOGICAL_SELECTION */

/* SOURCE_PUSH_PAINTED_CHARACTER */

fn optional(value: &str) -> Option<usize> {
    if value == "-" { None } else { Some(value.parse().expect("optional integer")) }
}

fn unhex(value: &str) -> String {
    assert_eq!(value.len() % 2, 0, "hex has an even byte length");
    let bytes: Vec<u8> = value.as_bytes().chunks_exact(2).map(|pair| {
        u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).expect("hex byte")
    }).collect();
    String::from_utf8(bytes).expect("UTF-8 cell")
}

fn main() {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input).unwrap();
    let mut lines = input.lines();
    let header: Vec<usize> = lines.next().expect("header").split('\t')
        .map(|value| value.parse().expect("integer header")).collect();
    assert_eq!(header.len(), 6, "six header fields");
    let (mut start, mut end) = ((header[0], header[1]), (header[2], header[3]));
    if start > end { std::mem::swap(&mut start, &mut end); }
    let (columns, row_count) = (header[4], header[5]);
    let mut physical = Vec::new();
    let mut metadata = Vec::new();
    let mut byte_offsets = Vec::new();
    let mut char_offsets = Vec::new();
    for _ in 0..row_count {
        let fields: Vec<&str> = lines.next().expect("frame row").split('\t').collect();
        assert_eq!(fields.len(), columns + 3, "one field per cell plus row metadata");
        let wrapped = match fields[0] { "1" => true, "0" => false, _ => panic!("wrapped boolean") };
        let margin_column = optional(fields[1]);
        let suffix_column = optional(fields[2]);
        let mut text = String::new();
        let mut separators = Vec::new();
        let mut bytes = vec![None; columns + 1];
        let mut characters = vec![None; columns + 1];
        let mut metadata_characters = vec![0; columns + 1];
        let mut scalar_count = 0usize;
        for (column, encoded) in fields[3..].iter().enumerate() {
            let (width, encoded) = encoded.split_once(':').expect("width:hex cell");
            let width: usize = width.parse().expect("cell width");
            if width == 0 { continue; }
            bytes[column] = Some(text.len());
            characters[column] = Some(scalar_count);
            metadata_characters[column] = scalar_count;
            if width == 2 { metadata_characters[column + 1] = scalar_count; }
            for character in unhex(encoded).chars() {
                push_painted_character(&mut text, &mut separators, scalar_count as i32, character);
                scalar_count += 1;
            }
        }
        bytes[columns] = Some(text.len());
        characters[columns] = Some(scalar_count);
        metadata_characters[columns] = scalar_count;
        let margin_gap = margin_column.map(|column| metadata_characters[column]);
        let _suffix_start = suffix_column.map(|column| metadata_characters[column]);
        let copy = CopyRow { wrapped, margin_gap, /* SOURCE_SUFFIX_INITIALIZER */ };
        physical.push(text);
        metadata.push((copy, separators));
        byte_offsets.push(bytes);
        char_offsets.push(characters);
    }
    assert!(lines.next().is_none(), "no extra frame rows");
    let whole = physical.join("\n");
    let locate = |point: (usize, usize)| {
        if point == (row_count, 0) { return whole.len(); }
        physical[..point.0].iter().map(|row| row.len() + 1).sum::<usize>()
            + byte_offsets[point.0][point.1].expect("cell endpoint is not a wide continuation")
    };
    let first = locate(start);
    let last = locate(end);
    let first_offset = if start.0 == row_count { 0 } else {
        char_offsets[start.0][start.1].expect("scalar endpoint")
    };
    let copied = logical_selection(&whole[first..last], start.0, first_offset, |index| {
        let (row, separators) = &metadata[index];
        (*row, separators.as_slice())
    });
    for byte in copied.as_bytes() { print!("{byte:02x}"); }
    println!();
}
