//! After a crash: the empty bar's first row offers to report it. Enter opens
//! the Report page (the crash is in the events log), and the offer stays until
//! the report is opened on GitHub; Ctrl+Enter dismisses it.

use std::sync::Arc;

use crate::provider::{Modifier, Outcome, Provider, Query, ResultItem};

/// Opens Settings on the Report page.
pub type ReportOpener = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

const ID: &str = "crash";
pub const TITLE: &str = "Flick closed unexpectedly. Report it?";
pub const SUBTITLE: &str = "Enter: report · Ctrl+Enter: dismiss";

/// Whether there is a crash to offer, and clearing it; the real ones are
/// `report::crashed` / `report::clear_crash`.
pub struct CrashMark {
    pub crashed: Box<dyn Fn() -> bool + Send + Sync>,
    pub clear: Box<dyn Fn() + Send + Sync>,
}

pub struct CrashProvider {
    mark: CrashMark,
    open_report: ReportOpener,
}

impl CrashProvider {
    pub fn new(mark: CrashMark, open_report: ReportOpener) -> Self {
        CrashProvider { mark, open_report }
    }

    fn row() -> ResultItem {
        ResultItem {
            id: ID.into(),
            provider: "crash",
            title: TITLE.into(),
            subtitle: SUBTITLE.into(),
            score: 1000,
            icon: "builtin:report".into(),
            ..Default::default()
        }
    }
}

impl Provider for CrashProvider {
    fn name(&self) -> &'static str {
        "crash"
    }

    fn query(&self, _q: &Query) -> Vec<ResultItem> {
        Vec::new()
    }

    fn empty_query(&self) -> Vec<ResultItem> {
        if (self.mark.crashed)() {
            vec![Self::row()]
        } else {
            Vec::new()
        }
    }

    fn item(&self, id: &str) -> Option<ResultItem> {
        (id == ID).then(Self::row)
    }

    fn activate(&self, id: &str, modifier: Modifier) -> Result<Outcome, String> {
        if id != ID {
            return Err("unknown item".into());
        }
        if modifier == Modifier::None {
            // The page reads the mark to say the crash is included; sending
            // the report clears it (`open_report`).
            (self.open_report)()?;
            Ok(Outcome::Hide)
        } else {
            (self.mark.clear)();
            Ok(Outcome::Removed)
        }
    }

    /// A one-off offer: never learned, pinned or recorded.
    fn rank_key(&self, _id: &str) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    fn provider() -> (CrashProvider, Arc<AtomicBool>, Arc<AtomicUsize>) {
        let crashed = Arc::new(AtomicBool::new(true));
        let opened = Arc::new(AtomicUsize::new(0));
        let (c1, c2, o) = (crashed.clone(), crashed.clone(), opened.clone());
        let p = CrashProvider::new(
            CrashMark {
                crashed: Box::new(move || c1.load(Ordering::SeqCst)),
                clear: Box::new(move || c2.store(false, Ordering::SeqCst)),
            },
            Arc::new(move || {
                o.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        (p, crashed, opened)
    }

    #[test]
    fn the_row_shows_only_after_a_crash() {
        let (p, crashed, _) = provider();
        let rows = p.empty_query();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].title.as_str(), rows[0].subtitle.as_str()), (TITLE, SUBTITLE));
        assert!(p.query(&Query { text: "crash".into(), scope: None }).is_empty(), "never for typed text");
        crashed.store(false, Ordering::SeqCst);
        assert!(p.empty_query().is_empty());
    }

    #[test]
    fn enter_opens_the_report_with_the_crash_still_marked_ctrl_enter_dismisses() {
        // The Report page reads the mark to say the crash is included; sending
        // the report clears it (`open_report`).
        let (p, crashed, opened) = provider();
        assert_eq!(p.activate(ID, Modifier::None), Ok(Outcome::Hide));
        assert_eq!(opened.load(Ordering::SeqCst), 1);
        assert!(crashed.load(Ordering::SeqCst));

        let (p, crashed, opened) = provider();
        assert_eq!(p.activate(ID, Modifier::Ctrl), Ok(Outcome::Removed));
        assert_eq!(opened.load(Ordering::SeqCst), 0);
        assert!(!crashed.load(Ordering::SeqCst));
        assert!(p.rank_key(ID).is_none());
        assert!(p.activate("other", Modifier::None).is_err());
    }
}
