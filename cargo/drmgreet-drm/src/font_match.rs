use drmgreet_core::Result;
use fontconfig::{Fontconfig, Pattern, UnicodeCoverage, FC_CHARSET, FC_FAMILY};
use fontconfig_sys::{
    FcCharSet, FcCharSetCopy, FcCharSetDestroy, FcCharSetHasChar, FcNameParse, FcPatternDestroy,
    FcPatternGetCharSet, FcResultMatch,
};
use std::{
    ffi::CString,
    path::PathBuf,
    ptr::{self, NonNull},
};

struct Coverage(NonNull<FcCharSet>);

impl Coverage {
    fn new(pattern: &mut Pattern<'_>) -> Option<Self> {
        let mut charset = ptr::null_mut();
        // The pattern owns the returned set; take a reference before dropping it.
        unsafe {
            if FcPatternGetCharSet(pattern.as_mut_ptr(), FC_CHARSET.as_ptr(), 0, &mut charset)
                != FcResultMatch
                || charset.is_null()
            {
                return None;
            }
            NonNull::new(FcCharSetCopy(charset)).map(Self)
        }
    }

    fn contains(&self, ch: char) -> bool {
        // The set is valid for the lifetime of this owned reference.
        unsafe { FcCharSetHasChar(self.0.as_ptr(), ch as u32) != 0 }
    }
}

impl Drop for Coverage {
    fn drop(&mut self) {
        // Balance the reference acquired by FcCharSetCopy.
        unsafe { FcCharSetDestroy(self.0.as_ptr()) };
    }
}

pub(crate) struct Face {
    pub(crate) path: PathBuf,
    pub(crate) index: u32,
    pub(crate) nerd: bool,
    coverage: Option<Coverage>,
}

impl Face {
    pub(crate) fn might_contain(&self, ch: char) -> bool {
        self.coverage.as_ref().is_none_or(|set| set.contains(ch))
    }
}

pub(crate) fn sorted(pattern: &str) -> Result<Vec<Face>> {
    let config = Fontconfig::new().ok_or("could not initialize Fontconfig")?;
    let name = CString::new(pattern)?;
    // Preserve the full fc-match pattern syntax. from_pattern takes its own
    // reference; release the original reference returned by FcNameParse.
    let mut pattern = unsafe {
        let raw = NonNull::new(FcNameParse(name.as_ptr().cast()))
            .ok_or("could not parse the Fontconfig font pattern")?;
        let pattern = Pattern::from_pattern(&config, raw.as_ptr());
        FcPatternDestroy(raw.as_ptr());
        pattern
    };
    let matches = pattern.sort_fonts(UnicodeCoverage::NoTrim)?;
    Ok(matches
        .iter()
        .filter_map(|mut pattern| {
            let path = PathBuf::from(pattern.filename().ok()?);
            let index = u32::try_from(pattern.face_index().ok()?).ok()?;
            let nerd = pattern
                .get_string(FC_FAMILY)
                .is_ok_and(|name| name.contains("Nerd Font"));
            let coverage = Coverage::new(&mut pattern);
            Some(Face {
                path,
                index,
                nerd,
                coverage,
            })
        })
        .collect())
}
