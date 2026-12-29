use std::ops::Range;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::error::{Result, SpecLoopError};

/// Identity and immutable surroundings of one slice during an implementation pass.
#[derive(Debug, PartialEq, Eq)]
pub struct PlanSlice {
    /// One-based position in the plan.
    pub number: usize,
    pub total: usize,
    pub heading: String,
    prefix: [u8; 32],
    suffix: [u8; 32],
}

struct Section<'a> {
    heading: &'a str,
    body: Range<usize>,
}

impl PlanSlice {
    pub(super) fn read(text: &str, number: usize, path: &Path, id: &str) -> Result<Self> {
        let invalid = || {
            SpecLoopError::Workflow(format!(
                "no usable ordered slices in {} under ## Slices; run `spec-loop --plan --spec {id}`",
                path.display()
            ))
        };
        let sections = sections(text).ok_or_else(invalid)?;
        let section = sections
            .get(number.checked_sub(1).ok_or_else(invalid)?)
            .ok_or_else(invalid)?;
        Ok(Self {
            number,
            total: sections.len(),
            heading: section.heading.to_owned(),
            prefix: Sha256::digest(
                text.get(..section.body.start)
                    .ok_or_else(invalid)?
                    .as_bytes(),
            )
            .into(),
            suffix: Sha256::digest(text.get(section.body.end..).ok_or_else(invalid)?.as_bytes())
                .into(),
        })
    }

    pub const fn is_last(&self) -> bool {
        self.number == self.total
    }
}

/// Keep byte offsets in the original file so even whitespace outside the body is protected.
fn sections(text: &str) -> Option<Vec<Section<'_>>> {
    let mut slices = Vec::new();
    let mut inside = false;
    let mut fence = None;
    let mut offset = 0_usize;
    for raw in text.split_inclusive('\n') {
        let start = offset;
        offset = offset.checked_add(raw.len())?;
        let line = raw.trim();
        if let Some((marker, length)) = fence {
            if line.len() >= length && line.chars().all(|ch| ch == marker) {
                fence = None;
            }
            continue;
        }
        if let Some(marker @ ('`' | '~')) = line.chars().next() {
            let count = line.chars().take_while(|ch| *ch == marker).count();
            if count >= 3 {
                fence = Some((marker, count));
            }
            continue;
        }
        let label = line.trim_start_matches('#');
        let level = line.len().checked_sub(label.len())?;
        if !(1..=3).contains(&level)
            || !(label.is_empty() || label.starts_with(char::is_whitespace))
        {
            continue;
        }
        if inside && let Some(Section { body, .. }) = slices.last_mut() {
            body.end = start;
        }
        if level < 3 {
            inside = line == "## Slices";
        } else if inside {
            slices.push(Section {
                heading: label.trim(),
                body: offset..text.len(),
            });
        }
    }
    for section in &slices {
        if section.heading.is_empty() || text.get(section.body.clone())?.trim().is_empty() {
            return None;
        }
    }
    Some(slices)
}
