//! Bitget and OKX require an application-level heartbeat. A successful
//! WebSocket control pong does not acknowledge a text ping.
use super::{Feed, Venue};
use anyhow::{Result, ensure};
use std::time::Duration;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

pub(crate) struct Heartbeat {
    text: bool,
    awaiting: bool,
    every: Duration,
    pub next: Instant,
}

impl Heartbeat {
    pub fn new(feed: &Feed) -> Self {
        Self::for_venue(feed.venue)
    }
    pub(crate) fn for_venue(venue: Venue) -> Self {
        let text = matches!(venue, Venue::Bitget | Venue::Okx);
        let every = Duration::from_secs(if venue == Venue::Bitget { 30 } else { 15 });
        Self {
            text,
            awaiting: false,
            every,
            next: Instant::now() + every,
        }
    }
    pub fn ping(&mut self) -> Result<Message> {
        ensure!(!self.awaiting, "交易所行情心跳未应答");
        self.next = Instant::now() + self.every;
        self.awaiting = self.text;
        Ok(if self.text {
            Message::Text("ping".into())
        } else {
            Message::Ping(Default::default())
        })
    }
    pub fn pong(&mut self) {
        self.awaiting = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn text_heartbeat_expects_an_application_reply() -> Result<()> {
        for venue in [Venue::Bitget, Venue::Okx] {
            let mut h = Heartbeat::for_venue(venue);
            assert_eq!(h.ping()?, Message::Text("ping".into()));
            assert!(h.ping().is_err());
            h.pong();
            assert_eq!(h.ping()?, Message::Text("ping".into()));
        }
        for venue in [Venue::Gate, Venue::Binance] {
            let mut h = Heartbeat::for_venue(venue);
            assert!(matches!(h.ping()?, Message::Ping(_)));
        }
        Ok(())
    }
}
