use crate::error::{BundlerError, Result};
use base64::Engine;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;

const HEADER: &str = "BUNDLE/1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Utf8,
    Base64,
}

impl Encoding {
    pub fn as_str(self) -> &'static str {
        match self {
            Encoding::Utf8 => "utf-8",
            Encoding::Base64 => "base64",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw {
            "utf-8" => Ok(Encoding::Utf8),
            "base64" => Ok(Encoding::Base64),
            other => Err(BundlerError::Parse(format!("unknown encoding: {other}"))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Section {
    pub name: String,
    pub encoding: Encoding,
    pub data: Vec<u8>,
}

impl Section {
    pub fn utf8(name: impl Into<String>, content: impl AsRef<[u8]>) -> Self {
        Self {
            name: name.into(),
            encoding: Encoding::Utf8,
            data: content.as_ref().to_vec(),
        }
    }

    pub fn base64(name: impl Into<String>, bytes: &[u8]) -> Self {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        Self {
            name: name.into(),
            encoding: Encoding::Base64,
            data: encoded.into_bytes(),
        }
    }

    pub fn decoded_bytes(&self) -> Result<Vec<u8>> {
        match self.encoding {
            Encoding::Utf8 => Ok(self.data.clone()),
            Encoding::Base64 => base64::engine::general_purpose::STANDARD
                .decode(&self.data)
                .map_err(|err| BundlerError::Parse(format!("base64 decode failed: {err}"))),
        }
    }

    pub fn decoded_string(&self) -> Result<String> {
        let bytes = self.decoded_bytes()?;
        String::from_utf8(bytes).map_err(BundlerError::Utf8)
    }
}

#[derive(Debug, Clone)]
pub struct Bundle {
    pub sections: Vec<Section>,
}

impl Bundle {
    pub fn get(&self, name: &str) -> Option<&Section> {
        self.sections.iter().find(|section| section.name == name)
    }

    pub fn require(&self, name: &str) -> Result<&Section> {
        self.get(name)
            .ok_or_else(|| BundlerError::MissingSection(name.to_string()))
    }

    pub fn validate_required(&self) -> Result<()> {
        // Closed bundles add vendor/preflight sections; the base requirements stay the same.
        let required = ["meta.json", "Cargo.toml", "src.expanded.rs"];
        for name in required {
            if self.get(name).is_none() {
                return Err(BundlerError::MissingSection(name.to_string()));
            }
        }
        Ok(())
    }
}

pub fn write_bundle(path: &Path, sections: &[Section]) -> Result<()> {
    let mut file = File::create(path)?;
    writeln!(file, "{HEADER}")?;
    for section in sections {
        let len = section.data.len();
        writeln!(
            file,
            "SECTION {} {} {}",
            section.name,
            section.encoding.as_str(),
            len
        )?;
        file.write_all(&section.data)?;
        writeln!(file)?;
        writeln!(file, "ENDSECTION {}", section.name)?;
    }
    Ok(())
}

pub fn read_bundle(path: &Path) -> Result<Bundle> {
    let file = File::open(path)?;
    let mut reader = BufReader::new(file);
    let mut header = String::new();
    reader.read_line(&mut header)?;
    if header.trim_end() != HEADER {
        return Err(BundlerError::Parse("missing BUNDLE/1 header".to_string()));
    }
    let mut sections = Vec::new();
    loop {
        let mut line = String::new();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        let line = line.trim_end();
        let mut parts = line.split_whitespace();
        let marker = parts.next().unwrap_or_default();
        if marker != "SECTION" {
            return Err(BundlerError::Parse(format!(
                "expected SECTION line, got: {line}"
            )));
        }
        let name = parts
            .next()
            .ok_or_else(|| BundlerError::Parse("missing section name".to_string()))?;
        let encoding = parts
            .next()
            .ok_or_else(|| BundlerError::Parse("missing section encoding".to_string()))?;
        let length = parts
            .next()
            .ok_or_else(|| BundlerError::Parse("missing section length".to_string()))?;
        let encoding = Encoding::parse(encoding)?;
        let length: usize = length
            .parse()
            .map_err(|err| BundlerError::Parse(format!("invalid length: {err}")))?;
        let mut data = vec![0u8; length];
        reader.read_exact(&mut data)?;
        let mut footer = String::new();
        loop {
            let read = reader.read_line(&mut footer)?;
            if read == 0 {
                return Err(BundlerError::Parse(format!(
                    "missing ENDSECTION for {name}"
                )));
            }
            if footer.trim().is_empty() {
                footer.clear();
                continue;
            }
            break;
        }
        let footer = footer.trim_end();
        let expected_footer = format!("ENDSECTION {name}");
        if footer != expected_footer {
            return Err(BundlerError::InvalidSection(format!(
                "expected footer {expected_footer}, got {footer}"
            )));
        }
        sections.push(Section {
            name: name.to_string(),
            encoding,
            data,
        });
    }
    Ok(Bundle { sections })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn round_trip_sections() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("bundle.rsb");
        let sections = vec![
            Section::utf8("meta.json", "{\"bundle_version\":\"1\"}"),
            Section::base64("bin", &[0_u8, 1, 2]),
        ];
        write_bundle(&path, &sections).unwrap();
        let bundle = read_bundle(&path).unwrap();
        assert_eq!(bundle.sections.len(), 2);
        assert_eq!(bundle.sections[0].name, "meta.json");
        assert_eq!(
            bundle.sections[1].decoded_bytes().unwrap(),
            vec![0_u8, 1, 2]
        );
    }

    #[test]
    fn detects_length_mismatch() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("bundle.rsb");
        let mut file = File::create(&path).unwrap();
        writeln!(file, "{HEADER}").unwrap();
        writeln!(file, "SECTION meta.json utf-8 10").unwrap();
        file.write_all(b"short").unwrap();
        let err = read_bundle(&path).unwrap_err();
        assert!(matches!(err, BundlerError::Io(_) | BundlerError::Parse(_)));
    }

    #[test]
    fn detects_missing_required_sections() {
        let bundle = Bundle { sections: vec![] };
        let err = bundle.validate_required().unwrap_err();
        match err {
            BundlerError::MissingSection(name) => assert_eq!(name, "meta.json"),
            other => panic!("unexpected error: {other:?}"),
        }
    }
}
