//! What is said once a connection is encrypted, as JSON.
use crate::keys::{as_hex, Public};
use serde::{Deserialize, Serialize};

/// The most time one command may give, and a station may have left: a week.
pub const MOST_SECS: u64 = 7 * 24 * 3600;
/// Given as the time of [`Command::AddTime`], `SetTime` and the new sessions: no time runs out, until the owner locks the station,
/// ends the session or sets a time. Unlocked again, it goes on without a limit.
pub const UNLIMITED: u64 = u64::MAX;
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
    /// As `NewSession`, for a visitor whose name is known: the station doesn't ask for it. `fixed`: the visitor can't change it.
    NewSessionFor { secs: u64, name: String, #[serde(default)] fixed: bool },
    /// Gives the player of this session another name; an empty one is the station's own. What it became is in the status.
    Rename { name: String, #[serde(default)] fixed: bool },
    /// A session that couldn't be made ready: tries again.
    TryAgain,
    /// The same: begins without what is missing.
    StartAnyway,
    /// A session whose time is over isn't closed for so many seconds more, five minutes at most: somebody at the desk is at it.
    KeepOpen { secs: u64 },
    /// Brings the games up to date that need it before they start well, as after an update.
    GetGamesReady,
    /// Ends a game that hangs, by force if it doesn't end by itself, and nothing else: the session goes on. `game`: its id in
    /// `Status::running`; empty: all of them. `by`: who had it done, for the log; empty: somebody at the desk itself.
    CloseGame { game: String, #[serde(default)] by: String },
    /// As `NewSessionFor`, for a customer: what the desk has of them comes before the time begins to run.
    NewSessionOf { secs: u64, customer: Who, name: String, #[serde(default)] fixed: bool },
    /// The visitor who is here is a customer from now on: what this session has saved is kept.
    KeepAs { customer: Who },
    /// Begins a session at a free station that runs on an account or a code, under the name `session` that the desk gave it.
    LogIn { session: String, #[serde(default, skip_serializing_if = "Option::is_none")] customer: Option<Who>, name: String, #[serde(default)] fixed: bool, lease: Lease },
    /// Ends such a session: its visitor is done, and nothing more of the account is used.
    LogOff,
    /// Its visitor is away for a while: locked, the games go on, and little is used.
    Pause,
}

/// What a session may use of an account or a code. The desk has the balance; the station counts what is used by its own clock.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Lease {
    /// The account or code, by its id at the desk.
    pub purse: String,
    /// Goes up with each one of a session: an older one that comes late doesn't count.
    pub n: u64,
    /// So much may be used in this session in all, in milliseconds, with what was used before.
    pub limit_ms: u64,
    pub unlimited: bool,
    /// For so long from now nothing is used: a pass.
    pub pass_ms: u64,
    /// The session ends after so long without anybody touching anything, and after a pause of so long; 0: never.
    pub idle_secs: u32,
    pub paused_secs: u32,
    /// More was given by somebody at the desk, or typed in at this station: a station whose time was over goes on with it.
    pub opens: bool,
    pub shown: Shown,
}

/// What the visitor sees of their account.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Shown {
    /// What they log in with; empty for a code.
    pub login: String,
    /// When the pass ends that runs now, and when the next of the credit expires, in seconds since 1970; 0: never, or none.
    pub pass_ends: u64,
    pub expires: u64,
    /// At so many stations at once.
    pub places: u32,
    /// It has no break: nobody could tell this visitor from others who know the same code.
    pub no_break: bool,
}

/// What the desk lets visitors do by themselves at a station.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Rules {
    /// Log in with an account or a code.
    pub log_in: bool,
    /// Make an account.
    pub join: bool,
}

/// Something a visitor asks of the desk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "wish", rename_all = "snake_case")]
pub enum Wish {
    /// `code`: one for people with an account, used first.
    LogIn { login: Secret, pin: Secret, #[serde(default, skip_serializing_if = "Option::is_none")] code: Option<Secret> },
    /// At a free station, or for the account that is logged in.
    Code { code: Secret },
    Join { name: String, login: Secret, pin: Secret, #[serde(default, skip_serializing_if = "Option::is_none")] code: Option<Secret> },
    #[serde(other)]
    Unknown,
}

/// What came of it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "said", rename_all = "snake_case")]
pub enum Said {
    /// It is done: a session begins or goes on, or there is an account now.
    Done,
    /// The name and the PIN, or the code, aren't right: never which of them.
    Wrong,
    /// Too many tries.
    Wait { secs: u64 },
    /// There is nothing left on it.
    NoCredit,
    /// It is in use at another station.
    IsAt { station: String },
    /// Another station has what they saved last, or their time, and can't be reached.
    Elsewhere,
    /// This code is for people with an account.
    NeedsAccount,
    /// They had it before.
    UsedBefore,
    /// So much time was added; 0: something else than time.
    Added { secs: u64 },
    /// That can't be a name to log in with, or somebody has it.
    BadLogin,
    BadPin,
    NotAllowed,
    /// The station isn't free any more, or can't take them now.
    Busy,
    #[serde(other)]
    Failed,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Asked {
    pub id: String,
    pub what: Wish,
    /// The session it was asked in; "" for none.
    pub session: String,
}

/// A session that runs on an account or a code.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Using {
    pub session: String,
    pub purse: String,
    /// So much was used of the credit so far, in milliseconds. It only goes up.
    pub used_ms: u64,
    /// The last lease that counts, and its limit.
    pub n: u64,
    pub limit_ms: u64,
    /// What is left of its pass, by the station's clock.
    pub pass_ms: u64,
    pub paused: bool,
    /// Its time runs: somebody plays, or is on a break.
    pub runs: bool,
    /// There is time again after it was over, and it stays locked until whoever has the account logs in once more.
    pub waits: bool,
    /// So much ran under passes so far, in milliseconds. It only goes up.
    pub passed_ms: u64,
    /// How long it has been over; 0 for one that goes on.
    pub ago_secs: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct AccountsStatus {
    /// [`crate::ACCOUNTS`] of the station.
    pub version: u32,
    /// As a desk gave them; None since it was started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Rules>,
    /// A visitor asked for something.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub asks: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub using: Option<Using>,
    /// Sessions that are over, until the desk has counted them.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub over: Vec<Using>,
}

/// A customer, as a station knows them.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Who {
    /// By chance, in small hexadecimal digits.
    pub id: String,
    pub name: String,
    /// So many bytes are kept of each game at most.
    pub most: u64,
    /// The desk whose customer it is, as the station found it.
    pub desk: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// No session; locked.
    Free,
    /// Locked: the session's time is given, and begins to run as soon as everything is ready for its visitor.
    Preparing,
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
    /// The customer whose it is, by their id; None for a visitor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub customer: Option<String>,
}

/// Why a session couldn't be made ready.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NotReady {
    /// The desk is needed for it, and isn't there.
    NoDesk,
    NoRoom,
    /// What came can't be used.
    Damaged,
    /// Another station has what the customer saved last, and the desk hasn't got it from there yet. It goes on by itself then.
    Elsewhere,
    #[serde(other)]
    Failed,
}

/// How far a session is that is being made ready.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Preparing {
    /// Of 100; None when it isn't known.
    pub percent: Option<u8>,
    pub secs_left: Option<u32>,
    /// It waits for `TryAgain`, `StartAnyway` or the session's end.
    pub failed: Option<NotReady>,
}

/// The games that are being brought up to date, so that no visitor waits for that.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct GamesReady {
    pub done: u32,
    pub of: u32,
    /// The one it is at.
    pub title: Option<String>,
    /// Not all are done, and it goes on once the station is free.
    pub waits: bool,
    /// The first twenty that failed, by their titles.
    pub failed: Vec<String>,
}

/// The session before this one.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Ended {
    pub id: String,
    pub given_secs: u64,
    /// How long ago its visitor last played.
    pub ago_secs: u64,
}

/// Who plays, by the name that others see.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Player {
    pub name: String,
    /// The station is asking its visitor for it now.
    pub asks: bool,
    /// The visitor can't change it.
    pub fixed: bool,
}
/// The longest name of a player, in characters.
pub const LONGEST_PLAYER: usize = 64;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Status {
    pub protocol: u32,
    pub name: String,
    /// The station's program's version.
    pub version: String,
    pub state: State,
    /// With `unlimited` it says [`MOST_SECS`] and means nothing.
    pub left_secs: u64,
    /// The session has no time that could run out.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unlimited: bool,
    pub game: Option<String>,
    pub session: Option<SessionInfo>,
    pub previous: Option<Ended>,
    pub now: Moment,
    /// None: this station takes no updates from a desk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateStatus>,
    /// How many reports on crashed games wait to be fetched.
    #[serde(default, skip_serializing_if = "none")]
    pub reports: u32,
    /// None: this station takes no games or settings from a desk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents: Option<ContentsStatus>,
    /// None: no session, or a station that has no names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<Player>,
    /// How far its log goes; None: it keeps none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<crate::events::EventsNow>,
    /// None: this station takes no files from a desk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files: Option<FilesStatus>,
    /// The large files that this station can pass on to others of its desk; None when it doesn't do that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub near: Option<NearStatus>,
    /// With [`State::Preparing`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preparing: Option<Preparing>,
    /// After so many minutes with its time over a session is closed; 0: never. None: this station doesn't do that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub close_after: Option<u32>,
    /// So many seconds until that happens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub closes_in: Option<u64>,
    /// None: this station doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub games_ready: Option<GamesReady>,
    /// None: this station knows no customers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saves: Option<SavesStatus>,
    /// None: this station knows no accounts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<AccountsStatus>,
    /// The games that run there now. None: this station doesn't say, and closes none of them alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<Vec<Running>>,
    /// None: this station gives nothing of what it has to its desk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gives: Option<GivesStatus>,
    /// None: this station shares no shaders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shaders: Option<ShadersStatus>,
}

/// What decides which shaders a station can use.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct ShadersStatus {
    /// [`crate::SHADERS`] of the station.
    pub version: u32,
    /// Another number when what fits there, or is there, is to be asked for again; 0: not known yet.
    pub rev: u32,
    /// The same at every station that can use the same ones; empty: not known.
    pub kind: String,
    /// The graphics card and its driver, for the owner to read.
    pub card: String,
    pub driver: String,
}

/// A game of a station, and which shaders fit it there.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub(crate) struct Shaders {
    pub game: String,
    pub title: String,
    pub fits: String,
    /// It is made before anybody plays.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ahead: bool,
    /// What was made there, by its checksum, and its size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub made: Option<(String, u64)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lent: Option<String>,
    /// Those the game came to a bad end with.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bad: Vec<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct ShaderPage {
    pub rev: u32,
    pub from: u32,
    pub of: u32,
    pub list: Vec<Shaders>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Running {
    pub id: String,
    pub title: String,
    /// It is being closed for the desk.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub closing: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct SavesStatus {
    /// [`crate::SAVES`] of the station.
    pub version: u32,
    /// The session that waits for what the desk has of its customer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wants: Option<String>,
    /// The customers of whom the desk hasn't fetched everything yet.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<String>,
}

/// A game at a station.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Game {
    pub id: String,
    pub title: String,
    /// What it runs on: "windows", "ps2", ...
    pub kind: String,
    /// In bytes; 0 when it isn't known.
    pub size: u64,
    /// Offered to visitors.
    pub shown: bool,
    /// It came from a desk, and can be removed from one. A station's program leaves this alone.
    pub sent: bool,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum Value {
    On(bool),
    Number(i64),
    Text(String),
}

/// What a setting can be.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Takes {
    OnOff,
    Number { from: i64, to: i64 },
    OneOf(Vec<String>),
    /// At most so many characters.
    Text { longest: u32 },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Setting {
    pub name: String,
    pub value: Value,
    pub takes: Takes,
}

/// A file with games in it, as the station's program takes it.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Bundle {
    /// In small hexadecimal digits.
    pub sha256: String,
    pub size: u64,
    pub title: String,
}

/// A bundle that isn't installed.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct NotIn {
    pub title: String,
    pub why: Why,
}

/// The bundle that is to be sent next, and how much of it is there.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Wants {
    pub sha256: String,
    pub have: u64,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct ContentsStatus {
    /// [`crate::CONTENTS`] of the station.
    pub version: u32,
    /// Another number when its games and settings are to be asked for again.
    pub rev: u32,
    /// Which list this is about, by the desk's own name for it.
    pub plan: String,
    /// `Done`: nothing of the list is left to do. `failed` says what isn't there all the same.
    pub step: Step,
    /// What is coming or being installed.
    pub title: Option<String>,
    /// Bytes that have come, and bytes in all.
    pub have: u64,
    pub size: u64,
    /// Bundles that are installed, and bundles in all.
    pub done: u32,
    pub of: u32,
    /// The first twenty that couldn't be installed.
    pub failed: Vec<NotIn>,
    pub wants: Option<Wants>,
    /// The same for a desk that gives bundles in pieces.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<Need>,
    /// Games that go once the station is free.
    pub removing: u32,
    /// Whether the station has a code of its owner's; None when it doesn't say.
    pub code: Option<bool>,
}

/// A file that a desk hands out to its stations.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct SharedFile {
    /// In small hexadecimal digits.
    pub sha256: String,
    pub size: u64,
    /// What it is, by the name it has in the lists of downloads ("vcredist/2010/x86"). Never a path.
    pub name: String,
    #[serde(default)]
    pub version: String,
    pub kind: FileKind,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// One that is published, and that a station would download itself. Its checksum is in the lists the station has.
    Published,
    /// One of the owner's own, for a console: its name is the console, "/" and the name that the file has at the desk.
    Own,
    /// A pack of shaders: its name is "shaders/" and what it fits.
    Shaders,
    #[serde(other)]
    Unknown,
}

/// One of the owner's own files that is in its place at a station.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct OwnFile {
    /// Of the file as it came from a desk; empty for one that was there already.
    pub sha256: String,
    /// "ps2", ...
    pub console: String,
    /// What the program recognised it as.
    pub title: String,
}

/// What a station lacks of a file: the checksums of its pieces, or these pieces.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Need {
    pub sha256: String,
    pub sums: bool,
    pub pieces: Vec<u32>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct FilesStatus {
    /// [`crate::FILES`] of the station.
    pub version: u32,
    /// Which list this is about, by the desk's own name for it; empty: none since it was started.
    pub plan: String,
    /// `Done`: nothing of the list is left to do. `failed` says what isn't there all the same.
    pub step: Step,
    /// The name of what is coming.
    pub title: Option<String>,
    /// Bytes that are there, and bytes in all.
    pub have: u64,
    pub size: u64,
    /// Files that are in their places, files that won't be, and files in all.
    pub done: u32,
    pub not: u32,
    pub of: u32,
    /// The first twenty that won't be.
    pub failed: Vec<NotIn>,
    /// What is to be sent next.
    pub needs: Vec<Need>,
    /// Files that a game waits for and that aren't on the list, by their SHA-256.
    pub wanted: Vec<String>,
    /// The owner's own files that are there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub own: Vec<OwnFile>,
}

/// Something a station has that its desk can fetch.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Give {
    pub kind: GiveKind,
    /// What it is, by the name it has in the lists of downloads ("ps2/runtime"); for a file of the owner's own the console, "/" and a
    /// name. For a game its id at the station. Never a path.
    pub name: String,
    pub version: String,
    /// What the owner reads, for a game or a file of the owner's own.
    pub title: String,
    /// What a game runs on: "windows", "ps2", ...
    #[serde(skip_serializing_if = "String::is_empty")]
    pub runs_on: String,
    /// A game with 0 can't be packed there.
    pub size: u64,
    /// In small hexadecimal digits. Empty for a game, which is packed first; and for what is in its place there but wasn't kept as it
    /// came, so that it can't be given.
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
#[serde(rename_all = "snake_case")]
pub enum GiveKind {
    /// One that is published.
    File,
    /// One of the owner's own, for a console.
    Own,
    Game,
    #[default]
    #[serde(other)]
    Unknown,
}

/// A game that is packed for the desk.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct Made {
    pub name: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct GivesStatus {
    /// [`crate::GIVES`] of the station.
    pub version: u32,
    /// Another number with each new list of what there is; 0: nobody has asked yet.
    pub rev: u32,
    /// The list is being made.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub listing: bool,
    /// Nothing is given now, because somebody plays.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
    /// The game that is being packed or waits for that, and how far it is, of 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub making: Option<(String, u8)>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub made: Option<Made>,
    /// The last one that couldn't be packed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failed: Option<(String, Why)>,
}

/// What a station has of the large files that are being handed out, for the others.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(default)]
pub struct NearStatus {
    pub files: Vec<Holds>,
    /// Stations that sent it something that wasn't what it should be. It has nothing to do with them any more.
    #[serde(with = "keys_as_hex", skip_serializing_if = "Vec::is_empty")]
    pub wrong: Vec<Public>,
    /// Bytes that came from other stations, and that went to them, since its program was started.
    pub took: u64,
    pub gave: u64,
}

/// How many of a file's pieces a station has.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Holds {
    pub sha256: String,
    pub pieces: u32,
    pub of: u32,
}

/// A station that another one is introduced to, and the files that they may give each other.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Friend {
    #[serde(with = "as_hex")]
    pub key: Public,
    pub addr: std::net::SocketAddr,
    pub files: Vec<String>,
}

mod keys_as_hex {
    use crate::keys::{as_hex, Public};
    use serde::{Deserialize, Serialize};
    #[derive(Serialize, Deserialize)]
    struct Key(#[serde(with = "as_hex")] Public);
    pub fn serialize<S: serde::Serializer>(k: &[Public], s: S) -> Result<S::Ok, S::Error> {
        s.collect_seq(k.iter().map(|k| Key(*k)))
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Public>, D::Error> {
        Ok(Vec::<Key>::deserialize(d)?.into_iter().map(|k| k.0).collect())
    }
}

/// Something that isn't to be read in a log.
#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct Secret(pub String);
impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("…")
    }
}

/// What a desk changes at a station.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// Offers games to visitors, or doesn't.
    Show { games: Vec<String>, shown: bool },
    /// Removes games that came from a desk, once the station is free.
    Remove { games: Vec<String> },
    Set { values: Vec<(String, Value)> },
    /// The station's own name.
    Name { name: String },
    /// The code that opens the owner's menu there.
    Code { code: Secret },
    #[serde(other)]
    Unknown,
}

/// Why something wasn't changed.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Not {
    /// It came too late.
    Late,
    /// The station has no such game or setting, or doesn't know this change.
    Unknown,
    BadValue,
    /// Not a game that came from a desk.
    NotSent,
    #[serde(other)]
    Failed,
}

/// A game or setting that wasn't changed: its id or name, or nothing when it is about all.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Refused {
    pub what: String,
    pub why: Not,
}

fn none(n: &u32) -> bool {
    *n == 0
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
    /// Nobody is there to be given a name.
    NoSession,
    /// The station couldn't save it.
    NotSaved,
    /// The station is installing an update.
    Updating,
    /// The session isn't ready yet.
    Preparing,
    /// It runs on an account: its time is changed at the desk that has it.
    Account,
    /// The station doesn't know this command.
    #[serde(other)]
    Unknown,
}

/// Something a station has that is kept up to date.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct Part {
    /// Its fixed name, the same at the desk and at the station.
    pub name: String,
    /// Empty: it isn't there yet.
    pub version: String,
    /// Of the file it was installed from; empty when that isn't known.
    #[serde(default)]
    pub sha256: String,
}

/// A file a part is updated with.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Item {
    pub part: String,
    pub version: String,
    pub size: u64,
    /// In small hexadecimal digits.
    pub sha256: String,
}

/// How far an update is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    #[default]
    Idle,
    Receiving,
    /// All is there; the files are compared with their checksums.
    Checking,
    /// Checked, and not told to install.
    Ready,
    /// To be installed as soon as the station is free.
    Waiting,
    Installing,
    Done,
    Failed,
    #[serde(other)]
    Unknown,
}

/// Why an update wasn't taken, or failed. The station has what it had before.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    /// A list that can't be right.
    BadList,
    /// The station doesn't have this part.
    UnknownPart,
    /// The station has this version, a newer one, or had it before.
    Older,
    TooLarge,
    NoRoom,
    /// What came isn't the file that was announced.
    WrongFile,
    /// The station couldn't read or write its disk.
    Disk,
    /// Installing it failed.
    NotInstalled,
    /// The new version didn't start, and the old one is back.
    DidNotStart,
    /// Another desk is updating it, or it is installing.
    Busy,
    /// Its desk said something else since.
    Overtaken,
    /// Never from a station: a file is no longer at the desk.
    Gone,
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
pub struct UpdateStatus {
    /// [`crate::UPDATES`] of the station.
    pub version: u32,
    /// Another number when its parts are to be asked for again.
    pub rev: u32,
    /// Which update this is about, by the desk's own name for it.
    pub plan: String,
    /// Whether it is to be installed when the station is free.
    pub install: bool,
    pub step: Step,
    /// Bytes that have come, and bytes in all.
    pub have: u64,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
    /// The part that is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<String>,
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
    /// What the station has that is kept up to date.
    Parts,
    /// An update: what it is made of. The same one again changes only `install`; one of nothing takes the last one back.
    /// `at`: the station's time as it was said on this connection, so that an order which another one overtook isn't carried out.
    Update { id: String, items: Vec<Item>, install: bool, at: Moment },
    /// The games that are there, from this number on.
    Games { from: u32 },
    Settings,
    /// The bundles that are to be there.
    Send(SendList),
    /// These bundles of that list, by their SHA-256, won't come, and why: the others do.
    Without { id: String, bundles: Vec<(String, Why)> },
    /// `id` and `by` as for a command.
    Change { id: String, by: Moment, what: Change },
    /// The reports that wait.
    Reports,
    /// The desk has this one.
    DropReport { id: String },
    /// The files that are to be there.
    Files(FileList),
    /// The desk hasn't got these, by their SHA-256, and why.
    NoFiles { files: Vec<(String, Why)> },
    /// What happened after this number. The desk has all up to it on its disk.
    Events { era: String, after: u64 },
    /// The stations that this one may get large files from, and give them to, for so many seconds and at most so many bytes a
    /// second. Of the files in `wanted` some station lacks a part. It takes the place of what was said before.
    Near { friends: Vec<Friend>, secs: u32, speed: u64, wanted: Vec<String>, at: Moment },
    /// What the desk has of the customer of this session, by the checksum of the list of it: what the station lacks is in the answer.
    /// Without it, that is still to come; or with `cant` it doesn't come, because the desk can't read it.
    Bring { session: String, all: Option<crate::saves::Blob>, #[serde(default, skip_serializing_if = "std::ops::Not::not")] cant: bool },
    /// The saves that wait for the desk, but for these.
    Waiting { #[serde(default, skip_serializing_if = "Vec::is_empty")] but: Vec<String> },
    /// The desk has these.
    GotSaves { ids: Vec<String> },
    /// These aren't customers any more.
    Forget { customers: Vec<String> },
    /// What is new for accounts: the rules, a lease for a session, and the sessions that are over and counted.
    Accounts {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rules: Option<Rules>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lease: Option<(String, Lease)>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        counted: Vec<String>,
    },
    /// What a visitor asks.
    Wish,
    Said { id: String, said: Said },
    /// What the station can give, from this number on; `anew`: it is to look again first.
    Gives { from: u32, #[serde(default)] anew: bool },
    /// This game is to be packed.
    Make { name: String },
    /// The desk has it, or doesn't want it any more.
    Made { name: String },
    /// Which shaders fit there, from this number on; whether the desk wants those that games there make, and what is to begin anew.
    Shaders { from: u32, collect: bool, #[serde(default, skip_serializing_if = "Vec::is_empty")] anew: Vec<String>,
        /// What another station is making ahead and will give: no need to make it there too.
        #[serde(default, skip_serializing_if = "Vec::is_empty")] coming: Vec<String> },
}

/// A save that waits for the desk; with an empty `game` it is what the customer chose.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct WaitingSave {
    pub id: String,
    pub customer: String,
    pub session: String,
    pub game: String,
    pub save: crate::saves::Blob,
    /// The list that it was made from.
    pub base: Option<String>,
    pub ago_secs: u64,
}

/// What a station asks another one that it was introduced to.
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub(crate) enum NearAsk {
    /// The pieces it has of these.
    Have { files: Vec<String> },
    /// This piece. It comes as bytes: [`HERE`] and some of it, until all of it is there; or else [`NOT_HERE`].
    Piece { sha256: String, n: u32 },
}
/// Of each file that it has something of, a bit for each piece, in hexadecimal digits.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub(crate) struct NearHas {
    pub files: Vec<(String, String)>,
}
pub(crate) const NOT_HERE: u8 = 0;
pub(crate) const HERE: u8 = 1;

/// A list of bundles, or a part of one: these are number `from` and following of `of`. `at` as for an update.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct SendList {
    pub id: String,
    pub from: u32,
    pub of: u32,
    pub bundles: Vec<Bundle>,
    pub at: Moment,
    /// The desk can give them in pieces, as files are.
    #[serde(default)]
    pub pieces: bool,
}

/// A list of files, or a part of one, as [`SendList`] is of bundles.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct FileList {
    pub id: String,
    pub from: u32,
    pub of: u32,
    pub files: Vec<SharedFile>,
    pub at: Moment,
}

/// Some of what a station can give.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct GivePage {
    pub rev: u32,
    pub from: u32,
    pub of: u32,
    pub list: Vec<Give>,
}

/// Some of a station's games.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Games {
    pub from: u32,
    pub of: u32,
    pub list: Vec<Game>,
}

/// A piece of a file comes as bytes, not as JSON: this one, the file's SHA-256, where in it the piece begins, and the piece.
pub(crate) const PIECE: u8 = 1;
pub(crate) const PIECE_HEAD: usize = 1 + 32 + 8;
/// The bytes of a file sent at once.
pub(crate) const PIECE_SIZE: usize = 60_000;

/// Asks for a piece of a report, which is the whole answer: this one, where the piece begins, and the report's id.
pub(crate) const REPORT: u8 = 2;

/// Files that are handed out go in pieces of this size, of which each has a SHA-256 of its own.
pub const CHUNK: u64 = 4 << 20;
/// Some of a piece: this one, the file's SHA-256, the piece's number, where in the piece it begins, and the bytes.
pub(crate) const FILE: u8 = 3;
/// The checksums of a file's pieces: this one, the file's SHA-256, the number of the first piece, and 32 bytes for each.
pub(crate) const SUMS: u8 = 4;
/// So many checksums in one message.
pub(crate) const SUMS_AT_ONCE: usize = 1800;

/// Some of a file of a save, to a station: this one, its SHA-256, where in it the bytes begin, and the bytes.
pub(crate) const SAVE_IN: u8 = 5;
pub(crate) const SAVE_HEAD: usize = 1 + 32 + 8;
/// Asks for some of a file of a save, which is the whole answer: this one, its SHA-256, where in it that begins, and the
/// customer's id.
pub(crate) const SAVE_OUT: u8 = 6;

/// Asks for the checksums of the pieces of a file that the station gives: this one, the file's SHA-256 and the number of the first
/// piece. The answer is a message as with [`SUMS`], or [`NOT_NOW`], or [`NOT_THERE`].
pub(crate) const GIVE_SUMS: u8 = 7;
/// Asks for some of a piece: this one, the file's SHA-256, the piece's number and where in it that begins. The answer is a message as
/// with [`FILE`], or one of those two.
pub(crate) const GIVE_PIECE: u8 = 8;
/// Asks for some of a pack of shaders that a station made: this one, its SHA-256 and where in it that begins. The answer begins the same
/// and goes on with the bytes, or is one of these two.
pub(crate) const SHADERS: u8 = 9;
pub(crate) const SHADERS_HEAD: usize = 1 + 32 + 8;
pub(crate) const NOT_NOW: &[u8] = &[0];
pub(crate) const NOT_THERE: &[u8] = &[0, 1];

/// The answer to a piece.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct Took {
    /// How much of the file is there now, whatever was sent: the next piece begins here.
    pub have: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct Answer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub games: Option<Games>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settings: Option<Vec<Setting>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed: Option<Vec<Refused>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reports: Option<Vec<crate::reports::Report>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub events: Option<crate::events::Page>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<Vec<Part>>,
    /// Of each file of the update, how much is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub have: Option<Vec<u64>>,
    /// Of a customer's files, those that aren't there, and how much of each is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lacks: Option<Vec<(crate::saves::Blob, u64)>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting: Option<Vec<WaitingSave>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wish: Option<Asked>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gives: Option<GivePage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shaders: Option<ShaderPage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<Why>,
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
