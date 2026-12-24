//! What is said once a connection is encrypted, as JSON.
use serde::{Deserialize, Serialize};

/// The most time one command may give, and a station may have left: a week.
pub const MOST_SECS: u64 = 7 * 24 * 3600;
/// The longest message to a visitor, in characters.
pub const LONGEST_MESSAGE: usize = 300;
/// A command is good for this long after it was given.
pub const GOOD_FOR_MS: u64 = 10_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Command {
    /// Gives more time and unlocks. The visitor's session goes on where it was; a free station begins one.
    AddTime { secs: u64 },
    /// The same, with the time left set to this. 0: the time is up.
    SetTime { secs: u64 },
    /// Locks; the time left stops and is kept.
    Lock,
    /// Goes on with the time left.
    Unlock,
    /// Ends the session there is and destroys its saves, then begins another.
    NewSession { secs: u64 },
    /// Ends the session and destroys its saves. The station is free, and locked.
    EndSession,
    /// Shows the visitor a message.
    Message { text: String },
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No session; locked.
    Free,
    /// Unlocked, the time is running.
    Playing,
    /// Locked: the session's time has run out.
    TimeUp,
    /// Locked by the owner, with time left.
    Locked,
    /// Locked, with time left: the computer was started again.
    Restarted,
}

impl State {
    pub fn locked(self) -> bool {
        self != State::Playing
    }
}

/// A moment by the station's own clock. `start` changes each time the station's program starts, so that a command meant for
/// before that is never carried out after it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Moment {
    pub start: String,
    pub ms: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SessionInfo {
    pub id: String,
    /// How long ago it began.
    pub age_secs: u64,
    /// The time given so far.
    pub given_secs: u64,
    /// How long it has been locked; 0 while playing.
    pub idle_secs: u64,
}

/// The session before this one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ended {
    pub id: String,
    pub given_secs: u64,
    /// How long ago its visitor last played.
    pub ago_secs: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Status {
    pub protocol: u32,
    pub name: String,
    /// The station's program's version.
    pub version: String,
    pub state: State,
    pub left_secs: u64,
    pub game: Option<String>,
    pub session: Option<SessionInfo>,
    pub previous: Option<Ended>,
    pub now: Moment,
}

/// Why a command wasn't carried out.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// It came too late and was never carried out.
    Late,
    /// The station's session isn't the one the command was meant for.
    OtherSession,
    /// Unlocking a station that has no time left.
    NoTime,
    /// More time than a station takes, or none.
    BadTime,
    /// The station couldn't save it.
    NotSaved,
    /// The station doesn't know this command.
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub(crate) enum Request {
    Status,
    Do {
        /// Its own number, the same when it is sent again.
        id: String,
        /// Not to be begun after this.
        by: Moment,
        /// The session it is meant for ("" for none); left out when it doesn't matter.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session: Option<String>,
        what: Command,
    },
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refusal>,
    pub status: Status,
}

/// What the station says at the end of pairing.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Paired {
    pub protocol: u32,
    pub name: String,
}
