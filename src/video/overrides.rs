//! Preview-local interpretation, never script properties or source metadata.
use super::{ColorMetadata, ColorTag};
use anyhow::{Result, ensure};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ColorOverrides {
    pub transfer: Option<i64>,
    pub primaries: Option<i64>,
    pub matrix: Option<i64>,
    /// Modern range numbering: full=1, limited=0.
    pub range: Option<i64>,
}
#[cfg(test)]
mod tests;

impl ColorOverrides {
    pub fn is_default(self) -> bool {
        self == Self::default()
    }
    pub fn changes_samples(self) -> bool {
        self.matrix.is_some() || self.range.is_some()
    }
    pub fn apply(self, original: &ColorMetadata) -> Result<ColorMetadata> {
        ensure!(
            self.transfer
                .is_none_or(|v| matches!(v, 1 | 4 | 5 | 13 | 16 | 18)),
            "Unsupported transfer override"
        );
        ensure!(
            self.primaries.is_none_or(|v| matches!(v, 1 | 9 | 12)),
            "Unsupported primaries override"
        );
        ensure!(
            self.matrix.is_none_or(|v| matches!(v, 0 | 1 | 6 | 9)),
            "Unsupported matrix override"
        );
        ensure!(
            self.range.is_none_or(|v| matches!(v, 0 | 1)),
            "Unsupported range override"
        );
        let mut color = original.clone();
        if let Some(value) = self.transfer {
            color.transfer = ColorTag::Value(value);
        }
        if let Some(value) = self.primaries {
            color.primaries = ColorTag::Value(value);
        }
        if let Some(value) = self.matrix {
            color.matrix = ColorTag::Value(value);
            color.matrix_assumed_709 = false;
        }
        if let Some(value) = self.range {
            color.range = ColorTag::Value(value);
            color.legacy_range = ColorTag::Value(1 - value);
            color.range_defaulted = false;
        }
        Ok(color)
    }
}
