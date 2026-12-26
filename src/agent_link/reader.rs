//! PRD #2662 M9f: a connection to a host that runs no agent, over which the
//! daemon asks it to read a repository
//! ([`crate::agent_host::repo_read`]). It is one connection: a host reached
//! this way is deleted once it has answered, so a connection that is lost
//! ends the reading rather than being made again.

use std::sync::Arc;
use std::time::Duration;

use super::frame::{
    Attach, Frame, LINK_VERSION, LinkError, RepositoryAsk, RepositoryContents, RepositoryQuestion,
};
use super::session::{self, PING_EVERY};
use super::transport::{LinkIo, LinkSocket, LinkTransport, open_link};
use futures_util::SinkExt as _;

/// How long one attempt to connect may take, and how long to wait before the
/// next.
const ATTEMPT_LIMIT: Duration = Duration::from_secs(15);
const RETRY_AFTER: Duration = Duration::from_millis(500);

/// What a host answers when it cannot be asked.
const AGENT_IMAGE_TOO_OLD: &str = "the agent image's dot-agent-deck cannot read a repository for \
     the deck: this deck and its agent image are not of the same release. Upgrade the deck";

pub(crate) struct Reader {
    ws: LinkSocket<Box<dyn LinkIo>>,
    asked: u32,
}

impl Reader {
    /// Make the host `transport` leads to and connect to it with
    /// `session_key`, trying again until `by`.
    pub(crate) async fn open(
        transport: &Arc<dyn LinkTransport>,
        session_key: &str,
        by: tokio::time::Instant,
    ) -> Result<Self, String> {
        transport.prepare().await?;
        loop {
            let attempt = tokio::time::timeout(ATTEMPT_LIMIT, connect(transport, session_key));
            let why = match attempt.await {
                Ok(Ok(ws)) => return Ok(Self { ws, asked: 0 }),
                Ok(Err(Refused::ForGood(why))) => return Err(why),
                Ok(Err(Refused::Now(why))) => why,
                Err(_) => "connecting took too long".to_string(),
            };
            if tokio::time::Instant::now() + RETRY_AFTER >= by {
                return Err(format!("its sandbox could not be reached: {why}"));
            }
            tokio::time::sleep(RETRY_AFTER).await;
        }
    }

    /// Ask the host `question`, whose git runs with `env`.
    pub(crate) async fn ask(
        &mut self,
        env: &[(String, String)],
        question: RepositoryQuestion,
    ) -> Result<RepositoryContents, String> {
        self.asked += 1;
        let lost = |why: session::PumpEnd| format!("the connection to its sandbox ended ({why:?})");
        let ask = Frame::Repository(RepositoryAsk {
            req: self.asked,
            env: env.to_vec(),
            question,
        });
        session::send(&mut self.ws, &ask).await.map_err(lost)?;
        let mut ping = tokio::time::interval(PING_EVERY);
        loop {
            let frame = tokio::select! {
                frame = session::recv(&mut self.ws) => frame.map_err(lost)?,
                _ = ping.tick() => {
                    let beat = tokio_tungstenite::tungstenite::Message::Ping(Default::default());
                    self.ws.send(beat).await.map_err(|e| lost(session::PumpEnd::Io(e.to_string())))?;
                    continue;
                }
            };
            match frame {
                Frame::RepositoryReply(reply) if reply.req == self.asked => {
                    return reply
                        .contents
                        .ok_or_else(|| reply.error.unwrap_or_else(|| "no answer".to_string()));
                }
                // What a host says of itself; nobody runs on this one.
                _ => {}
            }
        }
    }
}

enum Refused {
    Now(String),
    ForGood(String),
}

async fn connect(
    transport: &Arc<dyn LinkTransport>,
    session_key: &str,
) -> Result<LinkSocket<Box<dyn LinkIo>>, Refused> {
    let now = |e: &dyn std::fmt::Display| Refused::Now(e.to_string());
    transport.before_dial().await.map_err(|e| now(&e))?;
    let io = transport.dial().await.map_err(|e| now(&e))?;
    let mut ws = open_link(io).await.map_err(|e| now(&e))?;
    let attach = Frame::Attach(Attach {
        link: LINK_VERSION,
        daemon_version: env!("DAD_VERSION").to_string(),
        session_key: session_key.to_string(),
        out_acked: 0,
        adopt: false,
    });
    session::send(&mut ws, &attach)
        .await
        .map_err(|e| Refused::Now(format!("{e:?}")))?;
    match session::recv(&mut ws).await {
        Ok(Frame::Hello(hello)) if hello.link == LINK_VERSION && hello.reads_repositories => Ok(ws),
        Ok(Frame::Hello(_)) => Err(Refused::ForGood(AGENT_IMAGE_TOO_OLD.to_string())),
        Ok(Frame::Error(error)) if error.code == LinkError::INCOMPATIBLE => Err(Refused::ForGood(
            super::remote_pty::cannot_talk_to_the_image(&error.message),
        )),
        Ok(Frame::Error(error)) => Err(Refused::Now(error.message)),
        Ok(other) => Err(Refused::Now(format!("no HELLO: {other:?}"))),
        Err(e) => Err(Refused::Now(format!("no greeting: {e:?}"))),
    }
}
