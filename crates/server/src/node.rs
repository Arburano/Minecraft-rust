//! Several dimensions on one server (T4-02, `docs/architecture/dimensions.md`).
//!
//! The node owns one [`World`] per dimension. Each has its own regions,
//! column store, generator, cache and physics; regions never span
//! dimensions. The node's thread routes every message from the connections
//! to the world the player is in, then ticks each world in turn. A player
//! travels between dimensions between ticks: it leaves one world (its
//! queued intents applied, as when leaving the server) and enters the other,
//! whose `Spawn` tells the client to start its world again. Player files
//! record the dimension, so a returning player joins where it left.
//!
//! Approach zones (T4-07, capability `space`): after the worlds tick, a
//! player or a grid whose center lies in one of its dimension's
//! `[[transition]]` boxes travels to the target dimension, arriving with its
//! center at the zone's `at`, keeping velocity and orientation. A grid gets
//! a new id in the target world ([`Node::grid_travels`] records both).
//!
//! Instances (T4-09, capability `instances`, [`crate::instances`]) are
//! worlds the node creates and drops while it runs.
//!
//! A build with one dimension and no instance template runs the world
//! directly, without the node.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossbeam_channel::Receiver;

use world::dimension::{DimensionDef, Transition};

use crate::game::{TICK_RATE, ToConn, ToWorld, World};
use crate::instances::{INSTANCE_COMMAND, InstanceCommand, InstanceHost, InstanceInfo};
use crate::players;

/// The command offline servers accept in chat to travel (development and
/// tests; gameplay travel comes from mods, e.g. portals).
pub const TRAVEL_COMMAND: &str = "/dimension";

/// The world a player is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// A permanent dimension: index into `worlds`.
    Fixed(usize),
    /// An instance by id.
    Instance(u64),
}

/// A live instance.
struct Instance {
    template: String,
    party: Vec<String>,
    world: World,
    dir: PathBuf,
    idle: u64,
}

/// Worlds by dimension, and where each player is.
pub struct Node {
    worlds: Vec<World>,
    /// Player id → the world it is in.
    at: HashMap<String, Place>,
    host: InstanceHost,
    instances: BTreeMap<u64, Instance>,
    next_instance: u64,
    /// Where player files live (the world folder).
    dir: PathBuf,
    /// Whether players may travel with [`TRAVEL_COMMAND`].
    commands: bool,
    travels: u64,
    /// Approach zones of each world, in the order of `worlds` (T4-07).
    transitions: Vec<Vec<Transition>>,
    grid_travels: Vec<GridTravel>,
}

/// A grid that went through an approach zone (T4-07).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridTravel {
    /// Where it was, and its id there.
    pub from: (String, u64),
    /// Where it is now, and its new id there.
    pub to: (String, u64),
}

impl Node {
    /// A node over `worlds` (the overworld first: new players start there).
    #[must_use]
    pub fn new(worlds: Vec<World>, dir: PathBuf, commands: bool) -> Self {
        Self {
            worlds,
            at: HashMap::new(),
            host: InstanceHost::default(),
            instances: BTreeMap::new(),
            next_instance: 1,
            dir,
            commands,
            travels: 0,
            transitions: Vec::new(),
            grid_travels: Vec::new(),
        }
    }

    /// Takes the approach zones of every world from the build's dimension
    /// definitions (T4-07).
    #[must_use]
    pub fn with_transitions(
        mut self,
        dimensions: &std::collections::BTreeMap<String, DimensionDef>,
    ) -> Self {
        self.transitions = self
            .worlds
            .iter()
            .map(|w| {
                dimensions
                    .get(w.dimension())
                    .map(|d| d.transitions.clone())
                    .unwrap_or_default()
            })
            .collect();
        self
    }

    /// Lets the node make instances from `host`'s templates (T4-09).
    #[must_use]
    pub fn with_instances(mut self, host: InstanceHost) -> Self {
        self.host = host;
        self
    }

    /// Grids moved through approach zones so far.
    #[must_use]
    pub fn grid_travels(&self) -> &[GridTravel] {
        &self.grid_travels
    }

    /// The worlds, to change (tests: grids and players without connections).
    #[doc(hidden)]
    pub fn worlds_mut(&mut self) -> &mut [World] {
        &mut self.worlds
    }

    /// Adds a spawned player without a connection to `dimension` (tests).
    #[doc(hidden)]
    pub fn insert_player_for_test(
        &mut self,
        id: &str,
        dimension: &str,
        pos: glam::DVec3,
        out: tokio::sync::mpsc::UnboundedSender<ToConn>,
    ) {
        if let Some(i) = self.index_of(dimension) {
            self.worlds[i].insert_player_for_test(id, pos, out);
            self.at.insert(id.to_owned(), Place::Fixed(i));
        }
    }

    /// The dimensions, in the order of their worlds.
    #[must_use]
    pub fn dimensions(&self) -> Vec<String> {
        self.worlds
            .iter()
            .map(|w| w.dimension().to_owned())
            .collect()
    }

    /// The dimension a player is in (an instance: its template's id).
    #[must_use]
    pub fn player_dimension(&self, id: &str) -> Option<&str> {
        self.at
            .get(id)
            .and_then(|&p| self.world(p))
            .map(World::dimension)
    }

    fn world(&self, place: Place) -> Option<&World> {
        match place {
            Place::Fixed(i) => self.worlds.get(i),
            Place::Instance(n) => self.instances.get(&n).map(|x| &x.world),
        }
    }

    fn world_mut(&mut self, place: Place) -> Option<&mut World> {
        match place {
            Place::Fixed(i) => self.worlds.get_mut(i),
            Place::Instance(n) => self.instances.get_mut(&n).map(|x| &mut x.world),
        }
    }

    /// Travels done so far.
    #[must_use]
    pub fn travels(&self) -> u64 {
        self.travels
    }

    /// The worlds (tests and statistics).
    #[must_use]
    pub fn worlds(&self) -> &[World] {
        &self.worlds
    }

    fn index_of(&self, dimension: &str) -> Option<usize> {
        self.worlds.iter().position(|w| w.dimension() == dimension)
    }

    /// Runs at 20 TPS until `stop` or until no connection can reach it.
    pub fn run(mut self, inbox: Receiver<ToWorld>, stop: Arc<AtomicBool>) {
        let period = Duration::from_secs(1) / u32::from(TICK_RATE);
        let mut next = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            if !self.tick(&inbox) {
                break;
            }
            next += period;
            let now = Instant::now();
            if next > now {
                std::thread::sleep(next - now);
            } else {
                next = now;
            }
        }
        for w in &mut self.worlds {
            w.stop();
        }
        for (_, mut x) in std::mem::take(&mut self.instances) {
            x.world.stop();
            drop_folder(x);
        }
    }

    /// One tick of every dimension. Returns `false` once no connection can
    /// reach the node.
    pub fn tick(&mut self, inbox: &Receiver<ToWorld>) -> bool {
        let start = Instant::now();
        loop {
            match inbox.try_recv() {
                Ok(msg) => self.route(msg),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => return false,
            }
        }
        if let Some(w) = self.worlds.first() {
            w.poll_mods();
        }
        for w in &mut self.worlds {
            w.step(start);
        }
        for x in self.instances.values_mut() {
            x.world.step(start);
        }
        self.expire_instances();
        self.cross_transitions();
        true
    }

    /// Players and grids in an approach zone travel (T4-07).
    fn cross_transitions(&mut self) {
        if self.transitions.iter().all(Vec::is_empty) {
            return;
        }
        let mut players = Vec::new();
        for (id, &place) in &self.at {
            let Place::Fixed(i) = place else { continue };
            let Some(pos) = self.worlds[i].player_pos(id) else {
                continue;
            };
            let zones = self.transitions.get(i).map_or(&[][..], Vec::as_slice);
            if let Some(t) = zones.iter().find(|t| t.contains(pos.to_array())) {
                players.push((id.clone(), t.to.clone(), t.at));
            }
        }
        for (id, to, at) in players {
            if let Err(e) = self.travel(&id, &to, Some(at)) {
                eprintln!("server: {id} at an approach zone to {to}: {e}");
            }
        }
        #[cfg(feature = "moving_grids")]
        self.move_grids();
    }

    #[cfg(feature = "moving_grids")]
    fn move_grids(&mut self) {
        for i in 0..self.worlds.len() {
            let zones = self.transitions.get(i).cloned().unwrap_or_default();
            for (mut grid, k) in self.worlds[i].take_grids_in(&zones) {
                let t = &zones[k];
                let from = (self.worlds[i].dimension().to_owned(), grid.id().0);
                let kept = grid.clone();
                let com = crate::grids::center_of(&grid);
                grid.pose.position += glam::DVec3::from_array(t.at) - com;
                let entered = match self.index_of(&t.to) {
                    Some(to) => self.worlds[to].insert_grid(grid.with_id(sim::grids::GridId(0))),
                    None => Err("no such dimension".into()),
                };
                match entered {
                    Ok(new) => self.grid_travels.push(GridTravel {
                        from,
                        to: (t.to.clone(), new.0),
                    }),
                    Err(e) => {
                        // Never lose a grid: it stays where it was (dormant).
                        eprintln!(
                            "server: grid {} of {} could not enter {}: {e}",
                            from.1, from.0, t.to
                        );
                        let _ = self.worlds[i].insert_grid(kept);
                    }
                }
            }
        }
    }

    fn route(&mut self, msg: ToWorld) {
        match msg {
            ToWorld::Join { id, name, out } => {
                // The world kicks a second session of the same player.
                let place = self.at.get(&id).copied().unwrap_or_else(|| {
                    // A returning player joins the dimension it left in.
                    let saved = players::load(&self.dir, &id).and_then(|s| s.dimension);
                    Place::Fixed(saved.and_then(|d| self.index_of(&d)).unwrap_or(0))
                });
                self.at.insert(id.clone(), place);
                if let Some(w) = self.world_mut(place) {
                    w.handle(ToWorld::Join { id, name, out });
                }
            }
            ToWorld::Leave { id } => {
                if let Some(place) = self.at.remove(&id)
                    && let Some(w) = self.world_mut(place)
                {
                    w.handle(ToWorld::Leave { id });
                }
            }
            ToWorld::Instance(command) => self.instance_command(command),
            ToWorld::ModProfile(reply) => {
                let lines = self
                    .worlds
                    .iter()
                    .chain(self.instances.values().map(|x| &x.world))
                    .flat_map(World::mod_profile)
                    .collect();
                let _ = reply.send(lines);
            }
            ToWorld::ReloadMods(target) => {
                if let Some(w) = self.worlds.first_mut() {
                    w.handle(ToWorld::ReloadMods(target));
                }
            }
            ToWorld::Travel { id, dimension, pos } => {
                if let Err(e) = self.travel(&id, &dimension, pos) {
                    self.tell(&id, &e);
                }
            }
            ToWorld::Chat { id, text } => {
                let mut words = text.split_whitespace();
                let command = words.next();
                if self.commands && command == Some(INSTANCE_COMMAND) {
                    let result = match words.next() {
                        Some("leave") => self.leave_instance(&id),
                        Some(template) => self
                            .create_instance(template, vec![id.clone()])
                            .and_then(|n| self.enter_instance(&id, n)),
                        None => Err(format!("{INSTANCE_COMMAND} <template>|leave")),
                    };
                    if let Err(e) = result {
                        self.tell(&id, &e);
                    }
                } else if self.commands && command == Some(TRAVEL_COMMAND) {
                    match words.next() {
                        Some(d) => {
                            if let Err(e) = self.travel(&id, d, None) {
                                self.tell(&id, &e);
                            }
                        }
                        None => {
                            let list = self.dimensions().join(", ");
                            self.tell(&id, &format!("dimensions: {list}"));
                        }
                    }
                } else if let Some(&place) = self.at.get(&id)
                    && let Some(w) = self.world_mut(place)
                {
                    // The world has commands of its own (test ships).
                    w.handle(ToWorld::Chat { id, text });
                }
            }
            msg => {
                let id = match &msg {
                    ToWorld::Intents { id, .. }
                    | ToWorld::ViewDistance { id, .. }
                    | ToWorld::Delivered { id, .. }
                    | ToWorld::Edit { id, .. }
                    | ToWorld::SetGameMode { id, .. }
                    | ToWorld::WantsLod { id, .. } => id.clone(),
                    _ => return,
                };
                if let Some(&place) = self.at.get(&id)
                    && let Some(w) = self.world_mut(place)
                {
                    w.handle(msg);
                }
            }
        }
    }

    /// A message to one player, as a chat line from the server.
    fn tell(&self, id: &str, text: &str) {
        let mut end = text.len().min(protocol::MAX_CHAT_LEN);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        if let Some(w) = self.at.get(id).and_then(|&p| self.world(p)) {
            w.send_to(
                id,
                ToConn::Event(protocol::ServerEvent::Chat {
                    from: String::new(),
                    text: text[..end].to_owned(),
                }),
            );
        }
    }

    /// Moves a player to the permanent dimension `dimension`, from any
    /// world (leaving an instance this way forgets the way back). The player
    /// must be spawned.
    pub fn travel(
        &mut self,
        id: &str,
        dimension: &str,
        pos: Option<[f64; 3]>,
    ) -> Result<(), String> {
        let Some(to) = self.index_of(dimension) else {
            return Err(format!(
                "no dimension {dimension:?} ({})",
                self.dimensions().join(", ")
            ));
        };
        let Some(&from) = self.at.get(id) else {
            return Err("not playing".into());
        };
        if from == Place::Fixed(to) {
            return Err(format!("already in {dimension}"));
        }
        self.move_player(id, from, Place::Fixed(to), pos, None)
    }

    /// Takes a player out of `from` into `to`; `return_to` is what an
    /// instance remembers.
    fn move_player(
        &mut self,
        id: &str,
        from: Place,
        to: Place,
        pos: Option<[f64; 3]>,
        return_to: Option<(String, [f64; 3])>,
    ) -> Result<(), String> {
        if self.world(to).is_none() {
            return Err("that world is gone".into());
        }
        let Some(mut p) = self.world_mut(from).and_then(|w| w.take_player(id)) else {
            return Err("not spawned yet".into());
        };
        p.return_to = return_to;
        if let Some(w) = self.world_mut(to) {
            w.insert_traveler(p, pos);
        }
        self.at.insert(id.to_owned(), to);
        self.travels += 1;
        Ok(())
    }

    /// Makes an instance of `template` for `party` (empty: anyone).
    pub fn create_instance(&mut self, template: &str, party: Vec<String>) -> Result<u64, String> {
        let Some(t) = self.host.templates.get(template) else {
            let known: Vec<&str> = self.host.templates.keys().map(String::as_str).collect();
            return Err(format!(
                "no instance template {template:?} ({})",
                known.join(", ")
            ));
        };
        if self.instances.len() >= self.host.max {
            return Err(format!(
                "the server runs its limit of {} instances",
                self.host.max
            ));
        }
        let live = self
            .instances
            .values()
            .filter(|x| x.template == template)
            .count();
        if live >= t.limit {
            return Err(format!(
                "{template} is at its limit of {} instances",
                t.limit
            ));
        }
        let n = self.next_instance;
        let dir = self.host.dir.join(n.to_string());
        let world = match (t.factory)(&dir) {
            Ok(w) => w,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(format!("instance of {template}: {e}"));
            }
        };
        self.next_instance += 1;
        self.instances.insert(
            n,
            Instance {
                template: template.to_owned(),
                party,
                world,
                dir,
                idle: 0,
            },
        );
        Ok(n)
    }

    /// Moves a spawned player into instance `n`, remembering where it was.
    pub fn enter_instance(&mut self, id: &str, n: u64) -> Result<(), String> {
        let Some(x) = self.instances.get(&n) else {
            return Err(format!("no instance {n}"));
        };
        if !x.party.is_empty() && !x.party.iter().any(|p| p == id) {
            return Err("not in that instance's party".into());
        }
        let spawn = self.host.templates.get(&x.template).and_then(|t| t.spawn);
        let from = match self.at.get(id) {
            // The client tells worlds apart by dimension, and two instances
            // of one template share it.
            Some(Place::Instance(_)) => return Err("leave this instance first".into()),
            Some(&place) => place,
            None => return Err("not playing".into()),
        };
        let back = self
            .world(from)
            .and_then(|w| Some((w.dimension().to_owned(), w.player_pos(id)?.to_array())));
        self.move_player(id, from, Place::Instance(n), spawn, back)
    }

    /// Returns a player from its instance.
    pub fn leave_instance(&mut self, id: &str) -> Result<(), String> {
        let Some(&place @ Place::Instance(n)) = self.at.get(id) else {
            return Err("not in an instance".into());
        };
        let back = self
            .instances
            .get(&n)
            .and_then(|x| x.world.return_point(id));
        let Some((dimension, pos)) = back else {
            return Err("not spawned yet".into());
        };
        let to = Place::Fixed(self.index_of(&dimension).unwrap_or(0));
        self.move_player(id, place, to, Some(pos), None)
    }

    /// Returns everyone in instance `n`, stops its world and deletes its
    /// folder. A player that cannot leave yet (not spawned) is disconnected
    /// with the world, saved at its way back.
    pub fn remove_instance(&mut self, n: u64) -> Result<(), String> {
        if !self.instances.contains_key(&n) {
            return Err(format!("no instance {n}"));
        }
        for id in self.players_in(n) {
            let _ = self.leave_instance(&id);
        }
        for id in self.players_in(n) {
            self.at.remove(&id);
        }
        if let Some(mut x) = self.instances.remove(&n) {
            x.world.stop();
            drop_folder(x);
        }
        Ok(())
    }

    fn players_in(&self, n: u64) -> Vec<String> {
        let mut ids: Vec<String> = self
            .at
            .iter()
            .filter(|&(_, &p)| p == Place::Instance(n))
            .map(|(id, _)| id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// The live instances, oldest first.
    #[must_use]
    pub fn instances(&self) -> Vec<InstanceInfo> {
        self.instances
            .iter()
            .map(|(&id, x)| InstanceInfo {
                id,
                template: x.template.clone(),
                players: self.players_in(id),
            })
            .collect()
    }

    /// Removes instances nobody has been in for their idle time.
    fn expire_instances(&mut self) {
        if self.instances.is_empty() {
            return;
        }
        let occupied: std::collections::HashSet<u64> = self
            .at
            .values()
            .filter_map(|p| match p {
                Place::Instance(n) => Some(*n),
                Place::Fixed(_) => None,
            })
            .collect();
        let mut expired = Vec::new();
        for (&n, x) in &mut self.instances {
            if occupied.contains(&n) {
                x.idle = 0;
                continue;
            }
            x.idle += 1;
            let limit = self
                .host
                .templates
                .get(&x.template)
                .map_or(0, |t| t.idle_ticks);
            if x.idle > limit {
                expired.push(n);
            }
        }
        for n in expired {
            let _ = self.remove_instance(n);
        }
    }

    fn instance_command(&mut self, command: InstanceCommand) {
        // A caller that stopped waiting is not an error.
        match command {
            InstanceCommand::Create {
                template,
                party,
                reply,
            } => {
                let _ = reply.send(self.create_instance(&template, party));
            }
            InstanceCommand::Enter {
                player,
                instance,
                reply,
            } => {
                let _ = reply.send(self.enter_instance(&player, instance));
            }
            InstanceCommand::Leave { player, reply } => {
                let _ = reply.send(self.leave_instance(&player));
            }
            InstanceCommand::Remove { instance, reply } => {
                let _ = reply.send(self.remove_instance(instance));
            }
            InstanceCommand::List { reply } => {
                let _ = reply.send(self.instances());
            }
        }
    }
}

/// Drops a stopped instance's world (closing its store) and its folder.
fn drop_folder(x: Instance) {
    let Instance { world, dir, .. } = x;
    drop(world);
    if let Err(e) = std::fs::remove_dir_all(&dir) {
        eprintln!("server: removing {}: {e}", dir.display());
    }
}
