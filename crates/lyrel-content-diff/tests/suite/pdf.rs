use lyrel_content_diff::non_text::{
    ContainerKind, ContentContainer, ContentDiff, ContentNotice, MemberMagnitude, MemberStatus,
    compare_non_text,
};
use lyrel_document::pdf::fixtures::{comparison_document, encrypted_reading_document};

const RED: [u8; 3] = [1, 0, 0];
const BLUE: [u8; 3] = [0, 0, 1];

fn compare(before: &[u8], after: &[u8]) -> ContentContainer {
    let Some(ContentDiff::Container(container)) = compare_non_text(before, after) else {
        panic!("PDF magic bytes must select the page container");
    };
    assert_eq!(container.kind, ContainerKind::Pdf);
    *container
}

#[test]
fn pdf_changed_referenced_resources_with_equal_page_streams() {
    let before = comparison_document(&[RED, RED, BLUE], 96);
    let after = comparison_document(&[RED, BLUE], 96);
    let container = compare(&before, &after);
    assert_eq!(container.unchanged, 1);
    assert!(container.notices.is_empty());
    assert_eq!(container.members.len(), 2);
    let [modified, deleted] = container.members.as_slice() else {
        unreachable!()
    };
    assert_eq!(modified.id, "2");
    assert_eq!(modified.status, MemberStatus::Modified);
    assert!(matches!(
        modified.magnitude,
        Some(MemberMagnitude::Picture(_))
    ));
    let ContentDiff::Picture(picture) = &modified.content else {
        panic!("expected raster comparison")
    };
    let region = &picture.regions()[0];
    assert!((44..=52).contains(&region.x));
    assert!((92..=100).contains(&region.y));
    assert_eq!(deleted.id, "3");
    assert_eq!(deleted.status, MemberStatus::Deleted);
    let ContentDiff::Picture(picture) = &deleted.content else {
        panic!("expected deleted page preview")
    };
    assert!(picture.before().is_some());
    assert!(picture.after().is_none());
}

#[test]
fn pdf_page_cap_counts_only_the_compared_prefix() {
    let before = comparison_document(&[RED; 201], 96);
    let mut colors = [RED; 201];
    colors[200] = BLUE;
    let after = comparison_document(&colors, 96);
    let container = compare(&before, &after);
    assert_eq!(container.unchanged, 200);
    assert!(container.members.is_empty());
    assert_eq!(container.notices, [ContentNotice::PdfPageLimit]);
}

#[test]
fn pdf_one_side_and_intact_to_unreadable_have_distinct_results() {
    let after = comparison_document(&[RED, BLUE], 96);
    let added = compare(&[], &after);
    assert_eq!(added.unchanged, 0);
    assert_eq!(added.members.len(), 2);
    for member in added.members {
        assert_eq!(member.status, MemberStatus::Added);
        let ContentDiff::Picture(picture) = member.content else {
            panic!("expected added page preview")
        };
        assert!(picture.before().is_none());
        assert!(picture.after().is_some());
    }
    for (bad, notice) in [
        (encrypted_reading_document(), ContentNotice::PdfLocked),
        (b"%PDF-1.7\ncorrupt\0".to_vec(), ContentNotice::PdfInvalid),
        (b"not a PDF".to_vec(), ContentNotice::IncompatibleSides),
    ] {
        let failed = compare(&bad, &after);
        assert_eq!(failed.unchanged, 0);
        assert!(failed.members.is_empty());
        assert_eq!(failed.notices, [notice]);
    }
}

#[test]
fn pdf_render_budget_reduces_resolution_without_dropping_pages() {
    let after = comparison_document(&[RED; 30], 1400);
    let container = compare(&[], &after);
    assert_eq!(container.members.len(), 30);
    assert!(container.notices.is_empty());
    let mut pixels = 0;
    for member in container.members {
        let ContentDiff::Picture(picture) = member.content else {
            panic!("expected page preview")
        };
        let (w, h) = picture.dimensions();
        assert!((850..=960).contains(&w));
        assert_eq!(w, h);
        pixels += u64::from(w) * u64::from(h);
    }
    assert!(pixels <= 24 * 1024 * 1024);
}

#[test]
fn pdf_preserves_presence_when_page_exceeds_render_limits() {
    let after = comparison_document(&[RED], 24_000);
    let container = compare(&[], &after);
    assert_eq!(container.notices, [ContentNotice::PdfRenderLimit]);
    assert_eq!(container.members.len(), 1);
    assert_eq!(container.members[0].status, MemberStatus::Added);
    assert_eq!(
        container.members[0].content,
        ContentDiff::Notice(ContentNotice::PdfRenderLimit)
    );
}

#[test]
fn pdf_lists_a_modified_page_whose_render_fails() {
    // The fingerprint proves the page changed; the render cap only hides how.
    // Dropping the member would report "0 changed" for a known edit.
    let before = comparison_document(&[RED], 24_000);
    let after = comparison_document(&[BLUE], 24_000);
    let container = compare(&before, &after);
    assert_eq!(container.unchanged, 0);
    assert_eq!(container.notices, [ContentNotice::PdfRenderLimit]);
    assert_eq!(container.members.len(), 1);
    assert_eq!(container.members[0].id, "1");
    assert_eq!(container.members[0].status, MemberStatus::Modified);
    assert_eq!(
        container.members[0].content,
        ContentDiff::Notice(ContentNotice::PdfRenderLimit)
    );
}
