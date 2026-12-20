//! Whether a click at a point would land on the element an agent named ([`crate::cdp::Pages::aim`]), asked before the
//! display clicks it with the pointer.
//!
//! The browser's accessibility, where an agent's elements come from, does not say that something covers one: a click
//! at its place could press a banner's button instead. The page that shows is asked, in a world of its own the page
//! cannot see (`aim.js`), which is told apart from the others by that page alone. What a closed shadow tree holds no
//! script sees, not even there: the browser is asked then what is on top, and a frame there is taken for the one the
//! element is in (a captcha's box, for one, is another site's frame in such a tree).

use std::collections::HashMap;

const SCRIPT: &str = include_str!("aim.js");
/// How long a page may take over the script, in milliseconds: the display waits for no more (`AIM_WAIT`).
const SCRIPT_TIME: u32 = 300;

/// What a command asked of a page answers: its main frame, a world of its own in it, what the script says there, what
/// is on top at the point, and what that is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Frame,
    World,
    Script,
    Top,
    Node,
}

/// What sends a page (its session) a command and its parameters: its id, once queued.
pub type Sender<'a> = &'a mut dyn FnMut(&str, &str, &str) -> Option<u64>;

/// An asking under way: the point and the frame asked about, as the script takes them, the commands not answered yet,
/// each with its page and step, and whom to tell.
pub struct Aim {
    query: String,
    waiting: HashMap<u64, (String, Step)>,
    hit: bool,
    done: Box<dyn FnOnce(bool) + Send>,
}

impl Aim {
    /// Asks each of `pages` (their sessions): only the one that shows says yes.
    pub fn new<'a>(
        (x, y, width, height): (f64, f64, f64, f64),
        pages: impl Iterator<Item = &'a String>,
        send: Sender,
        done: impl FnOnce(bool) + Send + 'static,
    ) -> Aim {
        let query = serde_json::json!({"x": x, "y": y, "width": width, "height": height}).to_string();
        let waiting = pages
            .filter_map(|page| Some((send(page, "Page.getFrameTree", "{}")?, (page.clone(), Step::Frame))))
            .collect();
        Aim { query, waiting, hit: false, done: Box::new(done) }
    }

    /// The answer `message` to command `id`, if it was one of this asking's: true then.
    pub fn answered(&mut self, id: u64, message: &serde_json::Value, send: Sender) -> bool {
        let Some((page, step)) = self.waiting.remove(&id) else { return false };
        if let Some((method, params, next)) = self.next(step, &message["result"])
            && let Some(id) = send(&page, method, &params.to_string())
        {
            self.waiting.insert(id, (page, next));
        }
        true
    }

    fn next(&mut self, step: Step, result: &serde_json::Value) -> Option<(&'static str, serde_json::Value, Step)> {
        match step {
            Step::Frame => {
                let params = serde_json::json!({
                    "frameId": result["frameTree"]["frame"]["id"].as_str()?, "worldName": "",
                });
                Some(("Page.createIsolatedWorld", params, Step::World))
            }
            Step::World => {
                let params = serde_json::json!({
                    "expression": format!("({SCRIPT})({})", self.query),
                    "contextId": result["executionContextId"].as_u64()?,
                    "returnByValue": true,
                    "timeout": SCRIPT_TIME,
                });
                Some(("Runtime.evaluate", params, Step::Script))
            }
            Step::Script => {
                let said = &result["result"]["value"];
                self.hit |= said == "yes";
                let params = serde_json::json!({"x": said[0].as_i64()?, "y": said[1].as_i64()?});
                Some(("DOM.getNodeForLocation", params, Step::Top))
            }
            Step::Top => {
                let params = serde_json::json!({"backendNodeId": result["backendNodeId"].as_u64()?});
                Some(("DOM.describeNode", params, Step::Node))
            }
            Step::Node => {
                self.hit |= result["node"]["nodeName"] == "IFRAME";
                None
            }
        }
    }

    /// A page went away: it says nothing more.
    pub fn gone(&mut self, page: &str) {
        self.waiting.retain(|_, (asked, _)| asked != page);
    }

    /// Whether nothing more can change its answer.
    pub fn over(&self) -> bool {
        self.hit || self.waiting.is_empty()
    }

    pub fn tell(self) {
        (self.done)(self.hit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    /// An asking of `pages`, the commands it sent (page, method, parameters), numbered in order from 1, and its answer.
    struct Asking {
        aim: Option<Aim>,
        sent: Vec<(String, String, Value)>,
        said: Arc<Mutex<Option<bool>>>,
    }

    impl Asking {
        fn of(pages: &[&str]) -> Asking {
            let said = Arc::new(Mutex::new(None));
            let (mut sent, told) = (Vec::new(), said.clone());
            let pages: Vec<String> = pages.iter().map(|&page| page.to_owned()).collect();
            let aim = Aim::new((120.0, 137.5, 200.0, 60.0), pages.iter(), &mut sender(&mut sent), move |hit| {
                *told.lock().unwrap() = Some(hit)
            });
            Asking { aim: Some(aim), sent, said }
        }

        /// Answers command `id`, and gives what was sent then, and what was told by then.
        fn answer(&mut self, id: usize, result: Value) -> (Option<(String, String, Value)>, Option<bool>) {
            let (before, aim) = (self.sent.len(), self.aim.as_mut().expect("under way"));
            assert!(aim.answered(id as u64, &json!({"result": result}), &mut sender(&mut self.sent)));
            if aim.over() {
                self.aim.take().expect("under way").tell();
            }
            (self.sent.get(before).cloned(), *self.said.lock().unwrap())
        }

        /// Takes page command `id` (its frame) to the script's answer `said`.
        fn script(&mut self, id: usize, said: Value) -> (Option<(String, String, Value)>, Option<bool>) {
            let (world, _) = self.answer(id, json!({"frameTree": {"frame": {"id": "F"}}}));
            assert_eq!(world.expect("a world").1, "Page.createIsolatedWorld");
            let (script, _) = self.answer(self.sent.len(), json!({"executionContextId": 7}));
            let (_, method, params) = script.expect("the script");
            assert_eq!((method.as_str(), &params["contextId"]), ("Runtime.evaluate", &json!(7)));
            let expression = params["expression"].as_str().expect("an expression");
            assert!(expression.ends_with(r#"({"height":60.0,"width":200.0,"x":120.0,"y":137.5})"#), "{expression}");
            self.answer(self.sent.len(), json!({"result": {"value": said}}))
        }
    }

    fn sender(sent: &mut Vec<(String, String, Value)>) -> impl FnMut(&str, &str, &str) -> Option<u64> {
        |page, method, params| {
            sent.push((page.to_owned(), method.to_owned(), serde_json::from_str(params).expect("parameters")));
            Some(sent.len() as u64)
        }
    }

    #[test]
    fn the_page_that_shows_says_whether_the_element_is_on_top() {
        let mut asking = Asking::of(&["A", "B"]);
        assert_eq!(asking.script(1, json!("no")), (None, None), "the other page may still be the one that shows");
        assert_eq!(asking.script(2, json!("yes")), (None, Some(true)));
        let mut asking = Asking::of(&["A"]);
        assert_eq!(asking.script(1, json!("no")), (None, Some(false)));
        // No page to ask, one that went, and one that answers nothing to go on with.
        assert!(Asking::of(&[]).aim.is_some_and(|aim| aim.over()));
        let mut asking = Asking::of(&["A"]);
        asking.aim.as_mut().expect("under way").gone("A");
        assert!(asking.aim.is_some_and(|aim| aim.over() && !aim.hit));
        assert_eq!(Asking::of(&["A"]).answer(1, json!({})), (None, Some(false)));
    }

    #[test]
    fn what_a_closed_shadow_tree_holds_is_on_top_only_as_a_frame() {
        for (name, hit) in [("IFRAME", true), ("DIV", false)] {
            let mut asking = Asking::of(&["A"]);
            let (top, said) = asking.script(1, json!([140, 1460]));
            assert_eq!(top, Some(("A".into(), "DOM.getNodeForLocation".into(), json!({"x": 140, "y": 1460}))));
            assert_eq!(said, None);
            let (node, _) = asking.answer(4, json!({"backendNodeId": 31, "frameId": "F"}));
            assert_eq!(node, Some(("A".into(), "DOM.describeNode".into(), json!({"backendNodeId": 31}))));
            assert_eq!(asking.answer(5, json!({"node": {"nodeName": name}})), (None, Some(hit)));
        }
    }
}
