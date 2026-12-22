use crate::worlds::parse_world_id;

const VRCX_COLUMNS: &[&str] = &["ID", "Name", "Author ID", "Author Name", "Thumbnail"];

#[derive(Debug, PartialEq)]
pub struct ParsedImport {
    pub ids: Vec<String>,
    pub rejected: Vec<String>,
    pub duplicates: u32,
}

pub fn parse_import(text: &str) -> ParsedImport {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let header = lines.iter().enumerate().find_map(|(index, line)| {
        let fields = parse_csv_line(line);
        let id_column = fields.iter().position(|field| field == "ID")?;
        if fields
            .iter()
            .all(|field| VRCX_COLUMNS.contains(&field.as_str()))
        {
            Some((index, id_column))
        } else {
            None
        }
    });

    let mut ids = Vec::new();
    let mut rejected = Vec::new();
    let mut duplicates = 0u32;
    for (index, line) in lines.iter().enumerate() {
        if header.is_some_and(|(header_at, _)| header_at == index) {
            continue;
        }
        let cell = match header {
            Some((_, id_column)) => {
                let fields = parse_csv_line(line);
                let column = if fields.len() == 1 { 0 } else { id_column };
                fields.into_iter().nth(column).unwrap_or_default()
            }
            None => (*line).to_string(),
        };
        match parse_world_id(&cell) {
            Ok(id) => {
                if ids.iter().any(|existing| existing == &id) {
                    duplicates += 1;
                } else {
                    ids.push(id);
                }
            }
            Err(_) => rejected.push(clip(line)),
        }
    }
    ParsedImport {
        ids,
        rejected,
        duplicates,
    }
}

fn clip(line: &str) -> String {
    let mut short: String = line.chars().take(120).collect();
    if line.chars().count() > 120 {
        short.push('…');
    }
    short
}

fn parse_csv_line(line: &str) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut was_quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(character) = chars.next() {
        if quoted {
            if character == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    quoted = false;
                }
            } else {
                field.push(character);
            }
            continue;
        }
        if character == '"' && field.is_empty() {
            quoted = true;
            was_quoted = true;
            continue;
        }
        if character == ',' {
            fields.push(finish_field(&field, was_quoted));
            field.clear();
            was_quoted = false;
            continue;
        }
        field.push(character);
    }
    fields.push(finish_field(&field, was_quoted));
    fields
}

fn finish_field(field: &str, quoted: bool) -> String {
    if quoted {
        field.to_string()
    } else {
        field.trim().to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ids_and_links_one_per_line() {
        let parsed = parse_import(
            "\nwrld_00000000-0000-4000-8000-000000000005\n\nhttps://vrchat.com/home/world/wrld_00000000-0000-4000-8000-000000000001\n",
        );
        assert_eq!(
            parsed.ids,
            vec![
                "wrld_00000000-0000-4000-8000-000000000005".to_string(),
                "wrld_00000000-0000-4000-8000-000000000001".to_string(),
            ]
        );
        assert!(parsed.rejected.is_empty());
    }

    #[test]
    fn parses_vrcx_export_with_the_header_last() {
        let parsed = parse_import(
            "wrld_00000000-0000-4000-8000-000000000005,Sample World,usr_00000000-0000-4000-8000-0000000000b8,SampleAuthor,https://api.vrchat.cloud/api/1/image/file_00000000-0000-4000-8000-000000000001/5/256\nID,Name,Author ID,Author Name,Thumbnail\n",
        );
        assert_eq!(
            parsed.ids,
            vec!["wrld_00000000-0000-4000-8000-000000000005".to_string()]
        );
        assert!(parsed.rejected.is_empty());
    }

    #[test]
    fn reads_the_id_column_when_a_name_contains_a_comma() {
        let parsed =
            parse_import("Name,ID\n\"Pool, of Light\",wrld_00000000-0000-4000-8000-000000000005\n");
        assert_eq!(
            parsed.ids,
            vec!["wrld_00000000-0000-4000-8000-000000000005".to_string()]
        );
    }

    #[test]
    fn accepts_plain_ids_appended_to_a_csv_with_a_later_id_column() {
        let parsed = parse_import(
            "Name,ID\n\"Pool, of Light\",wrld_00000000-0000-4000-8000-000000000005\nwrld_00000000-0000-4000-8000-000000000001\n",
        );
        assert_eq!(
            parsed.ids,
            vec![
                "wrld_00000000-0000-4000-8000-000000000005",
                "wrld_00000000-0000-4000-8000-000000000001",
            ]
        );
        assert!(parsed.rejected.is_empty());
    }

    #[test]
    fn collapses_duplicate_ids_and_keeps_bad_lines() {
        let parsed = parse_import(
            "wrld_00000000-0000-4000-8000-000000000005\nwrld_00000000-0000-4000-8000-000000000005\nnot a world\n",
        );
        assert_eq!(parsed.ids.len(), 1);
        assert_eq!(parsed.duplicates, 1);
        assert_eq!(parsed.rejected.len(), 1);
    }
}
