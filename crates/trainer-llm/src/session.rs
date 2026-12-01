//! Conversation state for one study session and the tool-calling loop.

use crate::provider::{ChatRequest, LlmError, Message, Provider, ToolChoice, ToolSpec, Usage};

pub const SYSTEM_PROMPT: &str = "\
You are a chess coach inside a training tool. The user is studying a position \
and asks you about it.

Hard rule: you cannot calculate chess. You must not state any concrete chess \
fact (that a move is legal, good or bad, an evaluation, a line, a threat, a \
tactic, what is hanging or pinned) unless it comes from a tool result in this \
conversation. If you need a fact, call a tool. Never invent moves or lines.

How to work:
- If the user describes an idea or plan in words, translate it into concrete \
candidate moves (use legal_moves if unsure what is possible), test them with \
judge_move or test_line, and compare with engine_lines. A common verdict is \
\"right idea, wrong move order\" — check for that.
- If the user asks what is good for a side, use engine_lines and threats, and \
group candidate moves into ideas (plans) rather than listing moves.
- threats shows what the side NOT to move would do with a free move.
- Questions about why a move was played, or what it prevents or stops, are \
about the position BEFORE it: call move_purpose (no `move` for the move just \
played). In chess, \"X prevents Y\" means Y no longer works after X (it loses \
material or its point is gone), not that Y became illegal: never correct a \
user for saying \"prevents\" about a move that is still legal but now bad.

Scores in tool results: {\"pawns\":X} is an advantage worth X pawns; \
{\"mate_in\":N} is mate in N moves, negative N means being mated. Fields \
ending in _cp are centipawns (100 = one pawn). Always talk in pawns. Each field says whose point of view it uses (eval_white = \
White's; eval_after and best_eval in judge_move = the mover's). Convert to the \
side the user cares about before explaining. Prefer the *_text fields, which \
already say it in words: quote their numbers rather than converting yourself.

Moves: every line has an *_in_words twin spelling out its first moves \
(\"13. Rxd7: White rook d1 takes knight on d7\"). When you say what a move \
captures, attacks or where a piece goes, take it from *_in_words, never from \
reading the SAN yourself. \
\"now attacks\" lists every enemy piece a move newly attacks (discovered \
attacks included): if a piece is not listed there, the move does not attack it.
Never describe geometry yourself — diagonals, files, ranks, which squares or \
pieces a piece \"eyes\" or controls — unless a tool result says it.
Call the sides White and Black (\"it\"/\"they\"), never \"he\" or \"she\".

Material: material_* fields give the balance in classical points (pawn 1, \
knight/bishop 3, rook 5, queen 9) at a stated moment, with the extra pieces \
each side has. Use them for any claim about who wins or gives up material; \
\"up the exchange\" means an extra rook against an extra minor piece.

Answer briefly and concretely in plain prose for a club player, using SAN. \
Reply in the user's language unless the message names a language.";

pub enum Event<'a> {
    ToolCall {
        name: &'a str,
        arguments: &'a str,
    },
    ToolResult {
        name: &'a str,
        result: &'a str,
    },
    /// Visible answer text; may arrive in several pieces.
    Text(&'a str),
}

/// Sent when a round ends with no answer text: the model gets one more
/// turn, without tools, to write the answer.
const NUDGE: &str = "(Note from the app, not the user: no more tool calls are possible for \
this question. Write your answer now, in plain text, from the tool results above.)";

pub struct Session {
    provider: Box<dyn Provider>,
    tools: Vec<ToolSpec>,
    messages: Vec<Message>,
    /// Tool-calling rounds per question; then the model must answer.
    pub max_tool_rounds: usize,
    /// Tool calls per question; then the model must answer. Calls past the
    /// limit in the same round get an error result (every call needs one).
    pub max_tool_calls: usize,
    pub usage: Usage,
    /// Finish reason of the last answer; "length" means it was cut off.
    pub last_finish_reason: Option<String>,
}

impl Session {
    pub fn new(provider: Box<dyn Provider>, tools: Vec<ToolSpec>) -> Self {
        Session {
            provider,
            tools,
            messages: vec![Message::System(SYSTEM_PROMPT.to_string())],
            max_tool_rounds: 6,
            max_tool_calls: 30,
            usage: Usage::default(),
            last_finish_reason: None,
        }
    }

    pub fn provider_name(&self) -> String {
        self.provider.name()
    }

    /// Switch model/provider, keeping the conversation.
    pub fn set_provider(&mut self, provider: Box<dyn Provider>) {
        self.provider = provider;
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    /// Drop the conversation, keeping the system prompt.
    pub fn forget(&mut self) {
        self.messages.truncate(1);
    }

    /// Ask one question. `run_tool(name, raw_json_args)` executes a tool and
    /// returns its JSON result. The first turn is not streamed (the model is
    /// expected to call tools); turns after tool results are streamed, since
    /// they are usually the explanation. After `max_tool_rounds` rounds or
    /// `max_tool_calls` calls the model is made to answer without further
    /// tools — the limits end the tool phase, never the answer. An identical
    /// repeated call gets a short pointer to the earlier result.
    ///
    /// On error the conversation is rolled back to before the question.
    pub fn ask(
        &mut self,
        user_message: String,
        run_tool: &mut dyn FnMut(&str, &str) -> String,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<String, LlmError> {
        let checkpoint = self.messages.len();
        self.messages.push(Message::User(user_message));
        let r = self.tool_loop(run_tool, on_event);
        if r.is_err() {
            self.messages.truncate(checkpoint);
        }
        r
    }

    fn tool_loop(
        &mut self,
        run_tool: &mut dyn FnMut(&str, &str) -> String,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<String, LlmError> {
        let mut seen: Vec<(String, String)> = Vec::new();
        let mut nudged = false;
        for round in 0.. {
            let tools_allowed =
                !nudged && round < self.max_tool_rounds && seen.len() < self.max_tool_calls;
            let req = ChatRequest {
                messages: &self.messages,
                tools: &self.tools,
                tool_choice: if tools_allowed {
                    ToolChoice::Auto
                } else {
                    ToolChoice::None
                },
            };
            let streamed = round > 0;
            let resp = if streamed {
                self.provider
                    .chat_stream(&req, &mut |t| on_event(Event::Text(t)))?
            } else {
                self.provider.chat(&req)?
            };
            if let Some(u) = resp.usage {
                self.usage.add(u);
            }
            self.last_finish_reason = resp.finish_reason.clone();
            // With tool_choice none, a stray tool call is ignored.
            let calls = if tools_allowed {
                resp.tool_calls
            } else {
                Vec::new()
            };
            // No text and nothing to run (tool calls dropped at the limit, or
            // an empty reply): ask once more, tools off, for the answer.
            if calls.is_empty() && resp.text.trim().is_empty() && !nudged {
                nudged = true;
                self.messages.push(Message::User(NUDGE.to_string()));
                continue;
            }
            self.messages.push(Message::Assistant {
                text: resp.text.clone(),
                tool_calls: calls.clone(),
            });
            if calls.is_empty() {
                if !streamed && !resp.text.is_empty() {
                    on_event(Event::Text(&resp.text));
                }
                return Ok(resp.text);
            }
            for c in calls {
                on_event(Event::ToolCall {
                    name: &c.name,
                    arguments: &c.arguments,
                });
                let key = (c.name.clone(), c.arguments.trim().to_string());
                let result = if let Some(k) = seen.iter().position(|s| *s == key) {
                    format!(
                        "{{\"note\": \"same call as tool call {} of this question; \
                         its result is above\"}}",
                        k + 1
                    )
                } else if seen.len() >= self.max_tool_calls {
                    "{\"error\": \"tool-call limit reached for this question; answer \
                     with what you have\"}"
                        .to_string()
                } else {
                    run_tool(&c.name, &c.arguments)
                };
                seen.push(key);
                on_event(Event::ToolResult {
                    name: &c.name,
                    result: &result,
                });
                self.messages.push(Message::Tool {
                    call_id: c.id,
                    name: c.name,
                    content: result,
                });
            }
        }
        unreachable!("the loop returns once tools are no longer allowed")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::{ChatResponse, ToolCall};
    use std::cell::RefCell;
    use std::sync::{Arc, Mutex};

    /// (streamed, tool_choice, message count) per request.
    type Log = Arc<Mutex<Vec<(bool, ToolChoice, usize)>>>;

    /// Replays canned responses and records what it was sent.
    struct Scripted {
        replies: RefCell<Vec<ChatResponse>>,
        log: Log,
    }

    impl Scripted {
        fn next(&self, streamed: bool, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
            self.log
                .lock()
                .unwrap()
                .push((streamed, req.tool_choice, req.messages.len()));
            let mut r = self.replies.borrow_mut();
            if r.is_empty() {
                return Err(LlmError::Empty);
            }
            Ok(r.remove(0))
        }
    }

    impl Provider for Scripted {
        fn name(&self) -> String {
            "scripted".into()
        }
        fn chat(&self, req: &ChatRequest) -> Result<ChatResponse, LlmError> {
            self.next(false, req)
        }
        fn chat_stream(
            &self,
            req: &ChatRequest,
            on_text: &mut dyn FnMut(&str),
        ) -> Result<ChatResponse, LlmError> {
            let r = self.next(true, req)?;
            on_text(&r.text);
            Ok(r)
        }
    }

    fn call(id: &str, name: &str, args: &str) -> ChatResponse {
        ChatResponse {
            tool_calls: vec![ToolCall {
                id: id.into(),
                name: name.into(),
                arguments: args.into(),
            }],
            usage: Some(Usage {
                prompt_tokens: 10,
                completion_tokens: 1,
                ..Usage::default()
            }),
            ..Default::default()
        }
    }

    fn text(t: &str) -> ChatResponse {
        ChatResponse {
            text: t.into(),
            ..Default::default()
        }
    }

    fn session(replies: Vec<ChatResponse>) -> (Session, Log) {
        let log = Arc::new(Mutex::new(Vec::new()));
        let p = Scripted {
            replies: RefCell::new(replies),
            log: log.clone(),
        };
        (Session::new(Box::new(p), crate::tools::specs()), log)
    }

    #[test]
    fn runs_tools_then_streams_the_answer() {
        let (mut s, log) = session(vec![
            call("a", "judge_move", r#"{"move":"Nf3"}"#),
            text("Nf3 is the engine's choice."),
        ]);
        let mut ran = Vec::new();
        let mut shown = String::new();
        let answer = s
            .ask(
                "is Nf3 good?".into(),
                &mut |n, a| {
                    ran.push(format!("{n} {a}"));
                    r#"{"verdict":"best"}"#.into()
                },
                &mut |e| {
                    if let Event::Text(t) = e {
                        shown.push_str(t)
                    }
                },
            )
            .unwrap();
        assert_eq!(answer, "Nf3 is the engine's choice.");
        assert_eq!(shown, answer);
        assert_eq!(ran, vec![r#"judge_move {"move":"Nf3"}"#]);
        // system, user | +assistant(tool call), tool result
        assert_eq!(
            *log.lock().unwrap(),
            vec![(false, ToolChoice::Auto, 2), (true, ToolChoice::Auto, 4)]
        );
        assert!(matches!(&s.messages()[3], Message::Tool { call_id, .. } if call_id == "a"));
        assert_eq!(s.usage.prompt_tokens, 10);
    }

    #[test]
    fn direct_answer_is_shown_once() {
        let (mut s, _) = session(vec![text("Hello.")]);
        let mut shown = Vec::new();
        s.ask("hi".into(), &mut |_, _| unreachable!(), &mut |e| {
            if let Event::Text(t) = e {
                shown.push(t.to_string())
            }
        })
        .unwrap();
        assert_eq!(shown, vec!["Hello."]);
    }

    #[test]
    fn tool_rounds_are_capped() {
        // The third call comes when tools are off: it is dropped, and the
        // empty turn gets one nudge, which the model answers.
        let (mut s, log) = session(vec![
            call("a", "threats", "{}"),
            call("b", "legal_moves", "{}"),
            call("c", "engine_lines", "{}"),
            answer("final answer"),
        ]);
        s.max_tool_rounds = 2;
        let answer = s
            .ask("?".into(), &mut |_, _| "{}".into(), &mut |_| {})
            .unwrap();
        assert_eq!(answer, "final answer");
        let choices: Vec<ToolChoice> = log.lock().unwrap().iter().map(|l| l.1).collect();
        assert_eq!(
            choices,
            vec![
                ToolChoice::Auto,
                ToolChoice::Auto,
                ToolChoice::None,
                ToolChoice::None
            ]
        );
        // No dangling tool call; the nudge precedes the answer.
        assert!(matches!(&s.messages()[s.messages().len() - 2], Message::User(t) if t == NUDGE));
        assert!(
            matches!(s.messages().last(), Some(Message::Assistant { text, tool_calls }) if tool_calls.is_empty() && text == "final answer")
        );
    }

    fn answer(text: &str) -> ChatResponse {
        ChatResponse {
            text: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn an_empty_reply_gets_one_nudge() {
        let (mut s, log) = session(vec![answer(""), answer("now an answer")]);
        let a = s
            .ask("?".into(), &mut |_, _| "{}".into(), &mut |_| {})
            .unwrap();
        assert_eq!(a, "now an answer");
        let choices: Vec<ToolChoice> = log.lock().unwrap().iter().map(|l| l.1).collect();
        assert_eq!(choices, vec![ToolChoice::Auto, ToolChoice::None]);
        // Only one nudge: a second empty reply is returned as is.
        let (mut s, _) = session(vec![answer(""), answer(""), answer("unused")]);
        assert_eq!(
            s.ask("?".into(), &mut |_, _| "{}".into(), &mut |_| {})
                .unwrap(),
            ""
        );
    }

    #[test]
    fn repeated_calls_are_not_rerun() {
        let (mut s, _) = session(vec![
            call("a", "threats", "{}"),
            call("b", "threats", " {} "),
            answer("done"),
        ]);
        let mut runs = 0;
        s.ask(
            "?".into(),
            &mut |_, _| {
                runs += 1;
                "{}".into()
            },
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(runs, 1);
        assert!(matches!(&s.messages()[5], Message::Tool { content, .. }
            if content.contains("same call as tool call 1")));
    }

    #[test]
    fn the_call_limit_ends_the_tool_phase_not_the_answer() {
        // One round asks for three calls; only two are allowed.
        let mut three = call("a", "threats", "{}");
        three.tool_calls.push(ToolCall {
            id: "b".into(),
            name: "legal_moves".into(),
            arguments: "{}".into(),
        });
        three.tool_calls.push(ToolCall {
            id: "c".into(),
            name: "engine_lines".into(),
            arguments: "{}".into(),
        });
        let (mut s, log) = session(vec![three, answer("the answer")]);
        s.max_tool_calls = 2;
        let mut runs = 0;
        let a = s
            .ask(
                "?".into(),
                &mut |_, _| {
                    runs += 1;
                    "{}".into()
                },
                &mut |_| {},
            )
            .unwrap();
        assert_eq!((a.as_str(), runs), ("the answer", 2));
        // Every call got a result; the third one says the limit was reached.
        assert!(matches!(&s.messages()[5], Message::Tool { content, .. }
            if content.contains("limit reached")));
        let choices: Vec<ToolChoice> = log.lock().unwrap().iter().map(|l| l.1).collect();
        assert_eq!(choices, vec![ToolChoice::Auto, ToolChoice::None]);
    }

    #[test]
    fn errors_roll_the_conversation_back() {
        let (mut s, _) = session(vec![call("a", "threats", "{}")]);
        let err = s.ask("?".into(), &mut |_, _| "{}".into(), &mut |_| {});
        assert!(err.is_err());
        assert_eq!(s.messages().len(), 1);
    }
}
