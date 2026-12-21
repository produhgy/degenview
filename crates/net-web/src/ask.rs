//! The `Socket` port in a browser: one question over a WebSocket, the first message back as its
//! answer, for a venue with no HTTP address (Deriv).

use crate::feed::{Dialer, Link, LinkEvent};
use crate::pace;
use crate::sleep::sleep;
use degenview_market::ports::http::Error;
use degenview_market::ports::socket::{Question, Socket};
use std::time::Duration;
use web_time::Instant;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(8);
const ANSWER_TIMEOUT: Duration = Duration::from_secs(12);
const POLL: Duration = Duration::from_millis(10);

pub struct WebSocketAsk<D> {
    dialer: D,
}

impl<D> WebSocketAsk<D> {
    pub fn new(dialer: D) -> Self {
        Self { dialer }
    }
}

impl<D: Dialer + Send + Sync> Socket for WebSocketAsk<D> {
    fn ask(&self, question: &Question<'_>) -> Result<String, Error> {
        if let Some(pace) = question.pace {
            let wait = pace::limiter(pace).reserve(Instant::now(), pace::weight(pace));
            if !wait.is_zero() {
                sleep(wait);
            }
        }
        let message = question.message.to_owned();
        let mut link = self
            .dialer
            .dial(question.url, std::slice::from_ref(&message))
            .map_err(Error::Network)?;
        let answer = converse(&mut link, &message);
        link.close();
        answer
    }
}

fn converse(link: &mut impl Link, message: &str) -> Result<String, Error> {
    let started = Instant::now();
    loop {
        match link.poll() {
            Some(LinkEvent::Open) => break,
            Some(LinkEvent::Closed) => {
                return Err(Error::Network(
                    "the socket closed before it opened".to_owned(),
                ));
            }
            Some(_) => {}
            None if started.elapsed() >= CONNECT_TIMEOUT => {
                return Err(Error::Network("the socket did not open in time".to_owned()));
            }
            None => sleep(POLL),
        }
    }
    if !link.send(message) {
        return Err(Error::Network(
            "the socket closed before the question".to_owned(),
        ));
    }
    let asked = Instant::now();
    loop {
        match link.poll() {
            Some(LinkEvent::Text(text)) => return Ok(text),
            Some(LinkEvent::Binary(bytes)) => {
                return String::from_utf8(bytes)
                    .map_err(|_| Error::Network("the answer was not text".to_owned()));
            }
            Some(LinkEvent::Closed) => {
                return Err(Error::Network(
                    "the socket closed before answering".to_owned(),
                ));
            }
            Some(LinkEvent::Open) => {}
            None if asked.elapsed() >= ANSWER_TIMEOUT => {
                return Err(Error::Network("no answer in time".to_owned()));
            }
            None => sleep(POLL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spin::SpinLock;
    use std::collections::VecDeque;
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Echo(Arc<SpinLock<EchoState>>);

    /// What the server will say, what it was sent, and whether it was closed.
    type EchoState = (VecDeque<LinkEvent>, Vec<String>, bool);

    impl Link for Echo {
        fn poll(&mut self) -> Option<LinkEvent> {
            self.0.lock().0.pop_front()
        }
        fn send(&mut self, text: &str) -> bool {
            let mut state = self.0.lock();
            state.1.push(text.to_owned());
            state.0.push_back(LinkEvent::Text(format!("re:{text}")));
            true
        }
        fn close(&mut self) {
            self.0.lock().2 = true;
        }
    }

    impl Dialer for Echo {
        type Link = Echo;
        fn dial(&self, _: &str, _: &[String]) -> Result<Echo, String> {
            self.0.lock().0.push_back(LinkEvent::Open);
            Ok(self.clone())
        }
    }

    #[test]
    fn a_question_gets_the_first_message_back_and_the_socket_is_closed() {
        let echo = Echo::default();
        let answer = WebSocketAsk::new(echo.clone())
            .ask(&Question {
                url: "wss://api.derivws.com/websockets/v3?app_id=1",
                host: "api.derivws.com",
                port: 443,
                message: r#"{"ticks_history":"R_100"}"#,
                pace: None,
            })
            .unwrap();
        assert_eq!(answer, r#"re:{"ticks_history":"R_100"}"#);
        assert!(echo.0.lock().2);
    }
}
