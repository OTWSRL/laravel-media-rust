//! The sizes a picture is kept in, as WordPress names and measures them: a thumbnail cropped to
//! 150 by 150, a medium picture of at most 300 a side and a large one of at most 1024. A size
//! is made only of a picture that is larger than it: nothing is ever made larger than it was.
//!
//! Spatie's media library makes them, on a queue worker. A conversion is registered for each
//! size with no instructions of its own; each picture carries its own, written when it is
//! uploaded, with the exact width and height its size comes out at. So the measures the
//! library shows are the ones the worker was told, and no second sum has to agree with it.
//!
//! Which sizes a picture gets is said by the collection it is added to, since a conversion is
//! run for the collections it names and for no other: `file` for a file with none (everything
//! that isn't a picture, a picture no larger than a thumbnail, and one no worker here can
//! resize), then `thumbnail`, `medium` and `large`, each with every size up to its own.

use std::collections::BTreeMap;

use spatie_medialibrary::{Collection, Conversion, Fit, Manipulation, Media, MediaLibrary};

/// What Spatie's media library knows an item of the library as: the kind of its owner.
pub const OWNER: &str = "media_item";

/// The collection of a file that is kept in no other size.
pub(crate) const PLAIN: &str = "file";

/// A size: its name, what a person is shown, the box it fits in, and whether it is cropped to
/// fill the box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SizeRule {
    pub(crate) name: &'static str,
    pub(crate) label: &'static str,
    pub(crate) box_wide: u32,
    pub(crate) box_high: u32,
    pub(crate) crop: bool,
}

/// WordPress's sizes, smallest first. Each is also the name of the collection whose pictures
/// have that size and every one before it.
pub(crate) const SIZES: [SizeRule; 3] = [
    SizeRule {
        name: "thumbnail",
        label: "Thumbnail",
        box_wide: 150,
        box_high: 150,
        crop: true,
    },
    SizeRule {
        name: "medium",
        label: "Medium",
        box_wide: 300,
        box_high: 300,
        crop: false,
    },
    SizeRule {
        name: "large",
        label: "Large",
        box_wide: 1024,
        box_high: 1024,
        crop: false,
    },
];

/// One size of one picture: what it is called and what it measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Planned {
    pub(crate) rule: SizeRule,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// `side` scaled by `to / from`, rounded, and at least one pixel.
fn scaled(side: u32, to: u32, from: u32) -> u32 {
    let scaled = (u64::from(side) * u64::from(to) + u64::from(from) / 2) / u64::from(from.max(1));

    u32::try_from(scaled).unwrap_or(u32::MAX).max(1)
}

impl SizeRule {
    /// What a picture of `width` by `height` measures in this size, or `None` when the picture
    /// is no larger than the size: it is then used as it is.
    pub(crate) fn of(self, width: u32, height: u32) -> Option<(u32, u32)> {
        if width == 0 || height == 0 || (width <= self.box_wide && height <= self.box_high) {
            return None;
        }
        if self.crop {
            // The box, or as much of it as the picture fills.
            return Some((width.min(self.box_wide), height.min(self.box_high)));
        }
        // The side that is further over its bound decides, and comes out at the bound exactly.
        let by_width = u64::from(width) * u64::from(self.box_high) >= u64::from(height) * u64::from(self.box_wide);

        Some(if by_width {
            (self.box_wide, scaled(height, self.box_wide, width).min(self.box_high))
        } else {
            (scaled(width, self.box_high, height).min(self.box_wide), self.box_high)
        })
    }
}

/// The sizes a picture of `width` by `height` is kept in, smallest first.
pub(crate) fn planned(width: u32, height: u32) -> Vec<Planned> {
    SIZES
        .into_iter()
        .filter_map(|rule| {
            let (width, height) = rule.of(width, height)?;
            Some(Planned { rule, width, height })
        })
        .collect()
}

/// The collection a file is added to: the name of the largest size it is kept in.
pub(crate) fn collection(planned: &[Planned]) -> &'static str {
    planned.last().map_or(PLAIN, |largest| largest.rule.name)
}

/// What Spatie's media library is told to do for one size of one picture.
pub(crate) fn instructions(planned: &Planned) -> Vec<Manipulation> {
    vec![Manipulation::Resize {
        width: planned.width,
        height: planned.height,
        // A crop fills the box from the picture's middle. The other sizes were measured above
        // to the picture's own shape, so stretching to them changes nothing but the size.
        fit: if planned.rule.crop { Fit::Crop } else { Fit::Stretch },
    }]
}

/// What one size of a stored picture measures, as the worker was told: read from the picture's
/// own instructions.
pub(crate) fn measured(media: &Media, size: &str) -> Option<(u32, u32)> {
    measures(&media.manipulations, size)
}

fn measures(instructions: &BTreeMap<String, Vec<Manipulation>>, size: &str) -> Option<(u32, u32)> {
    instructions.get(size)?.iter().find_map(|told| match told {
        Manipulation::Resize { width, height, .. } => Some((*width, *height)),
        _ => None,
    })
}

/// Registers the collections and the conversions with Spatie's media library.
///
/// Each conversion is queued, whatever the application's default says: a picture is never
/// resized in the request that uploads it. Each is this package's own job, on a queue of its
/// own: see [`jobs`](crate::jobs). None is handed to an optimizer, which would be a program
/// outside the application. Each keeps its picture's format, so a PNG's transparency stays,
/// and writes a JPEG at WordPress's quality of 82.
pub(crate) fn register(library: &mut MediaLibrary) {
    crate::jobs::register(library);
    library.register_collection(OWNER, Collection::new(PLAIN));
    for (index, size) in SIZES.iter().enumerate() {
        library.register_collection(OWNER, Collection::new(size.name));
        library.register_conversion(
            OWNER,
            Conversion::new(size.name)
                .queued()
                .non_optimized()
                .keep_original_image_format()
                .quality(82)
                // For the pictures that have this size: those in its collection and in each larger one.
                .perform_on_collections(SIZES[index..].iter().map(|larger| larger.name)),
        );
    }
}

/// Whether `name` is the name of one of the collections this package registers for its items.
pub(crate) fn is_a_collection_of_the_librarys(name: &str) -> bool {
    name == PLAIN || SIZES.iter().any(|size| size.name == name)
}

/// Whether Spatie's media library was built with this package's collections: see the provider.
pub(crate) fn registered(library: &MediaLibrary) -> bool {
    let owner = spatie_medialibrary::ModelRef::new(OWNER, 0i64);
    let known: Vec<&str> = library
        .registered_collections(&owner)
        .into_iter()
        .map(|collection| collection.name.as_str())
        .collect();

    known.contains(&PLAIN) && SIZES.iter().all(|size| known.contains(&size.name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes_of(width: u32, height: u32) -> Vec<(&'static str, u32, u32)> {
        planned(width, height)
            .into_iter()
            .map(|planned| (planned.rule.name, planned.width, planned.height))
            .collect()
    }

    #[test]
    fn a_picture_is_kept_in_the_sizes_it_is_larger_than_and_never_made_larger() {
        for (width, height, sizes) in [
            // No larger than a thumbnail: used as it is.
            (150, 150, vec![]),
            (100, 60, vec![]),
            (1, 1, vec![]),
            // Larger than a thumbnail on one side only: cropped on that side.
            (200, 100, vec![("thumbnail", 150, 100)]),
            (100, 400, vec![("thumbnail", 100, 150), ("medium", 75, 300)]),
            (300, 300, vec![("thumbnail", 150, 150)]),
            (301, 300, vec![("thumbnail", 150, 150), ("medium", 300, 299)]),
            (1024, 768, vec![("thumbnail", 150, 150), ("medium", 300, 225)]),
            (
                4000,
                3000,
                vec![("thumbnail", 150, 150), ("medium", 300, 225), ("large", 1024, 768)],
            ),
            (
                3000,
                4000,
                vec![("thumbnail", 150, 150), ("medium", 225, 300), ("large", 768, 1024)],
            ),
            // A strip: a side never comes out at nothing.
            (
                32_768,
                1,
                vec![("thumbnail", 150, 1), ("medium", 300, 1), ("large", 1024, 1)],
            ),
            (
                2,
                20_000,
                vec![("thumbnail", 2, 150), ("medium", 1, 300), ("large", 1, 1024)],
            ),
        ] {
            assert_eq!(sizes_of(width, height), sizes, "{width} by {height}");
        }
        // Whatever the picture, no size is larger than it or than its own box, on either side.
        for width in [1, 2, 149, 150, 151, 299, 300, 301, 1023, 1024, 1025, 5000, 32_768] {
            for height in [1, 2, 149, 150, 151, 299, 300, 301, 1023, 1024, 1025, 5000, 32_768] {
                for size in planned(width, height) {
                    assert!(size.width >= 1 && size.height >= 1);
                    assert!(
                        size.width <= width && size.height <= height,
                        "{width} by {height}: {size:?}"
                    );
                    assert!(size.width <= size.rule.box_wide && size.height <= size.rule.box_high);
                    assert!(
                        size.width < width || size.height < height,
                        "{width} by {height} was copied at its own size"
                    );
                }
            }
        }
        assert_eq!(sizes_of(0, 100), vec![]);
    }

    #[test]
    fn the_collection_names_the_largest_size_and_a_conversion_runs_for_its_own_and_larger() {
        assert_eq!(collection(&planned(100, 100)), PLAIN);
        assert_eq!(collection(&planned(200, 100)), "thumbnail");
        assert_eq!(collection(&planned(400, 100)), "medium");
        assert_eq!(collection(&planned(2000, 100)), "large");

        let mut library = MediaLibrary::new();
        assert!(!registered(&library));
        register(&mut library);
        assert!(registered(&library));
    }

    #[test]
    fn a_size_is_measured_from_what_the_worker_was_told() {
        let plan = planned(4000, 3000);
        let told: BTreeMap<String, Vec<Manipulation>> = plan
            .iter()
            .map(|size| (size.rule.name.to_owned(), instructions(size)))
            .collect();

        assert_eq!(measures(&told, "thumbnail"), Some((150, 150)));
        assert_eq!(measures(&told, "medium"), Some((300, 225)));
        assert_eq!(measures(&told, "large"), Some((1024, 768)));
        assert_eq!(measures(&told, "huge"), None);
        assert_eq!(measures(&BTreeMap::new(), "medium"), None);
        assert!(matches!(
            instructions(&plan[0])[0],
            Manipulation::Resize { fit: Fit::Crop, .. }
        ));
        assert!(matches!(
            instructions(&plan[1])[0],
            Manipulation::Resize { fit: Fit::Stretch, .. }
        ));
    }
}
