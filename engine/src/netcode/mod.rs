pub mod transport;

const MAX_TICKS_PER_UPDATE: u32 = 5;
const AHEAD_SLOWDOWN: f32 = 1.1;

pub use ggrs;
pub use transport::{NetworkConditions, Transport, UdpTransport};

pub trait InputT:
    Copy
    + Clone
    + PartialEq
    + Default
    + bytemuck::Pod
    + bytemuck::Zeroable
    + serde::Serialize
    + serde::de::DeserializeOwned
    + 'static
{
}
impl<T> InputT for T where
    T: Copy
        + Clone
        + PartialEq
        + Default
        + bytemuck::Pod
        + bytemuck::Zeroable
        + serde::Serialize
        + serde::de::DeserializeOwned
        + 'static
{
}

#[derive(Debug)]
pub struct GgrsConfig<I: InputT>(std::marker::PhantomData<I>);

impl<I: InputT> ggrs::Config for GgrsConfig<I> {
    type Input = I;
    type State = Vec<u8>;
    type Address = String;
}

pub struct OnlineConfig {
    pub local_port: u16,
    pub remote_addr: String,
    pub local_player: usize,
}

pub enum SessionMode {
    Local,
    SyncTest {
        check_distance: usize,
    },
    Online(OnlineConfig),
    OnlineOver {
        transport: Box<dyn Transport>,
        remote_addr: String,
        local_player: usize,
    },
}

pub struct RollbackConfig {
    pub num_players: usize,
    pub input_delay: usize,
    pub max_prediction: usize,
    pub fps: u32,
    pub mode: SessionMode,
    pub max_frames: Option<u32>,
    pub conditions: Option<NetworkConditions>,
}

impl Default for RollbackConfig {
    fn default() -> Self {
        Self {
            num_players: 2,
            input_delay: 2,
            max_prediction: 8,
            fps: 60,
            mode: SessionMode::Local,
            max_frames: None,
            conditions: None,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct NetStats {
    pub synchronized: bool,
    pub ping_ms: u32,
    pub frames_ahead: i32,
    pub resimulated: u32,
    pub stalled_ticks: u32,
    pub disconnected: bool,
}

pub trait Rollbackable {
    type Input: InputT;
    fn advance(&mut self, inputs: &[Self::Input]);
    fn save(&self) -> Vec<u8>;
    fn load(&mut self, data: &[u8]);
}

enum SessionVariant<I: InputT> {
    Local,
    SyncTest(ggrs::SyncTestSession<GgrsConfig<I>>),
    P2P(ggrs::P2PSession<GgrsConfig<I>>),
}

pub struct RollbackSession<I: InputT> {
    variant: SessionVariant<I>,
    local_player: usize,
    num_players: usize,
    fixed_dt: f32,
    accumulator: f32,
    frame: u32,
    desync_frame: Option<u32>,
    disconnected: bool,
    max_frames: Option<u32>,
    headless: bool,
    max_prediction: usize,
    resimulated: u32,
    stalled_ticks: u32,
}

impl<I: InputT> RollbackSession<I> {
    pub fn new(config: RollbackConfig, headless: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let fixed_dt = 1.0 / config.fps as f32;
        let num_players = config.num_players;
        let max_frames = config.max_frames;
        let mut local_player: usize = 0;

        let mode = match config.mode {
            SessionMode::Online(online) => SessionMode::OnlineOver {
                transport: Box::new(UdpTransport::bind(online.local_port)?),
                remote_addr: online.remote_addr,
                local_player: online.local_player,
            },
            mode => mode,
        };

        let variant = match mode {
            SessionMode::Local => SessionVariant::Local,

            SessionMode::SyncTest { check_distance } => {
                let mut builder = ggrs::SessionBuilder::<GgrsConfig<I>>::new()
                    .with_num_players(num_players)
                    .with_max_prediction_window(config.max_prediction)
                    .with_input_delay(config.input_delay)
                    .with_fps(config.fps as usize)?
                    .with_check_distance(check_distance);
                for p in 0..num_players {
                    builder = builder.add_player(ggrs::PlayerType::Local, p)?;
                }
                SessionVariant::SyncTest(builder.start_synctest_session()?)
            }

            SessionMode::Online(_) => unreachable!(),

            SessionMode::OnlineOver {
                transport,
                remote_addr,
                local_player: player,
            } => {
                let socket = transport::PacketSocket::new(transport, config.conditions);
                local_player = player;
                let remote_player = 1 - local_player;

                let builder = ggrs::SessionBuilder::<GgrsConfig<I>>::new()
                    .with_num_players(num_players)
                    .with_max_prediction_window(config.max_prediction)
                    .with_input_delay(config.input_delay)
                    .with_fps(config.fps as usize)?
                    .with_desync_detection_mode(ggrs::DesyncDetection::On { interval: 1 });
                let builder = builder.add_player(ggrs::PlayerType::Local, local_player)?;
                let builder =
                    builder.add_player(ggrs::PlayerType::Remote(remote_addr), remote_player)?;
                SessionVariant::P2P(builder.start_p2p_session(socket)?)
            }
        };

        Ok(Self {
            variant,
            local_player,
            num_players,
            fixed_dt,
            accumulator: 0.0,
            frame: 0,
            desync_frame: None,
            disconnected: false,
            max_frames,
            headless,
            max_prediction: config.max_prediction,
            resimulated: 0,
            stalled_ticks: 0,
        })
    }

    pub fn frame(&self) -> u32 {
        self.frame
    }
    pub fn local_player(&self) -> usize {
        self.local_player
    }
    pub fn num_players(&self) -> usize {
        self.num_players
    }
    pub fn desync_detected(&self) -> bool {
        self.desync_frame.is_some()
    }
    /// The first frame reported as different, if any.
    pub fn desync_frame(&self) -> Option<u32> {
        self.desync_frame
    }
    pub fn fixed_dt(&self) -> f32 {
        self.fixed_dt
    }
    pub fn tick_fraction(&self) -> f32 {
        (self.accumulator / self.fixed_dt).clamp(0.0, 1.0)
    }

    pub fn confirmed_frame(&self) -> Option<i32> {
        match &self.variant {
            SessionVariant::P2P(sess) => Some(sess.confirmed_frame()),
            _ => None,
        }
    }

    pub fn max_frames_reached(&self) -> bool {
        if let Some(mf) = self.max_frames {
            match &self.variant {
                SessionVariant::P2P(sess) => sess.confirmed_frame() >= mf as i32,
                _ => self.frame >= mf,
            }
        } else {
            false
        }
    }

    pub fn frames_ahead(&self) -> i32 {
        match &self.variant {
            SessionVariant::P2P(sess) => sess.frames_ahead(),
            _ => 0,
        }
    }

    pub fn stats(&self) -> NetStats {
        let SessionVariant::P2P(sess) = &self.variant else {
            return NetStats::default();
        };
        NetStats {
            synchronized: sess.current_state() == ggrs::SessionState::Running,
            ping_ms: sess
                .network_stats(1 - self.local_player)
                .map_or(0, |stats| stats.ping as u32),
            frames_ahead: sess.frames_ahead(),
            resimulated: self.resimulated,
            stalled_ticks: self.stalled_ticks,
            disconnected: self.disconnected,
        }
    }

    pub fn ticks_due(&mut self, dt: f32) -> u32 {
        if self.headless {
            return 1;
        }
        let step = if self.frames_ahead() > 0 {
            self.fixed_dt * AHEAD_SLOWDOWN
        } else {
            self.fixed_dt
        };
        let due = consume_ticks(&mut self.accumulator, dt, step);
        if due == 0 {
            if let SessionVariant::P2P(sess) = &mut self.variant {
                sess.poll_remote_clients();
            }
        }
        due
    }

    pub fn update(
        &mut self,
        dt: f32,
        inputs: &[I],
        sim: &mut impl Rollbackable<Input = I>,
    ) -> bool {
        let mut advanced = false;
        for _ in 0..self.ticks_due(dt) {
            advanced |= self.tick(inputs, sim);
        }
        advanced
    }

    pub fn tick(&mut self, inputs: &[I], sim: &mut impl Rollbackable<Input = I>) -> bool {
        let mut advanced = true;

        match &mut self.variant {
            SessionVariant::Local => {
                sim.advance(inputs);
            }

            SessionVariant::SyncTest(sess) => {
                for (p, &inp) in inputs.iter().enumerate() {
                    sess.add_local_input(p, inp).expect("ggrs: add_local_input");
                }
                match sess.advance_frame() {
                    Ok(requests) => {
                        for req in requests {
                            handle_request(sim, req);
                        }
                    }
                    Err(e) => {
                        log::error!("GGRS SyncTest error: {e:?}");
                        self.desync_frame.get_or_insert(self.frame);
                    }
                }
            }

            SessionVariant::P2P(sess) => {
                sess.poll_remote_clients();

                for ev in sess.events() {
                    match ev {
                        ggrs::GgrsEvent::Synchronized { .. } => {
                            log::info!("GGRS: synchronized with remote");
                        }
                        ggrs::GgrsEvent::Disconnected { .. } => {
                            log::warn!("GGRS: remote disconnected");
                            self.disconnected = true;
                        }
                        ggrs::GgrsEvent::DesyncDetected { frame, .. } => {
                            if self.desync_frame.is_none() {
                                log::error!("GGRS: DESYNC DETECTED at frame {frame}");
                                self.desync_frame = Some(frame as u32);
                            }
                        }
                        _ => {}
                    }
                }

                self.resimulated = 0;
                if sess.current_state() != ggrs::SessionState::Running {
                    advanced = false;
                } else if prediction_full(sess, self.max_prediction) {
                    self.stalled_ticks += 1;
                    advanced = false;
                } else {
                    let before = sess.current_frame();
                    if let Err(e) =
                        sess.add_local_input(self.local_player, inputs[self.local_player])
                    {
                        log::warn!("add_local_input: {e:?}");
                    }
                    match sess.advance_frame() {
                        Ok(requests) => {
                            for req in requests {
                                if matches!(req, ggrs::GgrsRequest::AdvanceFrame { .. }) {
                                    self.resimulated += 1;
                                }
                                handle_request(sim, req);
                            }
                        }
                        Err(e) => log::error!("GGRS P2P error: {e:?}"),
                    }
                    self.resimulated = self.resimulated.saturating_sub(1);
                    advanced = sess.current_frame() > before;
                }
            }
        }

        if advanced {
            self.frame += 1;
        }

        if self.headless {
            if let SessionVariant::P2P(sess) = &self.variant {
                let step = if sess.frames_ahead() > 0 {
                    self.fixed_dt * AHEAD_SLOWDOWN
                } else {
                    self.fixed_dt
                };
                std::thread::sleep(std::time::Duration::from_secs_f32(step));
            }
        }

        advanced
    }
}

fn prediction_full<I: InputT>(sess: &ggrs::P2PSession<GgrsConfig<I>>, window: usize) -> bool {
    let ahead = sess.current_frame() - sess.confirmed_frame().max(0);
    window > 0 && ahead >= window as i32
}

fn consume_ticks(accumulator: &mut f32, dt: f32, step: f32) -> u32 {
    *accumulator += dt;
    let mut due = 0;
    while *accumulator >= step && due < MAX_TICKS_PER_UPDATE {
        *accumulator -= step;
        due += 1;
    }
    if *accumulator >= step {
        *accumulator = 0.0;
    }
    due
}

fn handle_request<R: Rollbackable>(sim: &mut R, request: ggrs::GgrsRequest<GgrsConfig<R::Input>>) {
    match request {
        ggrs::GgrsRequest::SaveGameState { cell, frame } => {
            let data = sim.save();
            let checksum = fletcher64(&data);
            cell.save(frame, Some(data), Some(checksum as u128));
        }
        ggrs::GgrsRequest::LoadGameState { cell, .. } => {
            let data = cell.load().expect("ggrs: loaded state should be Some");
            sim.load(&data);
        }
        ggrs::GgrsRequest::AdvanceFrame { inputs } => {
            let plain: Vec<R::Input> = inputs.iter().map(|(i, _status)| *i).collect();
            sim.advance(&plain);
        }
    }
}

pub fn fletcher64(data: &[u8]) -> u64 {
    let mut s1: u32 = 0;
    let mut s2: u32 = 0;
    for &b in data {
        s1 = s1.wrapping_add(b as u32);
        s2 = s2.wrapping_add(s1);
    }
    ((s2 as u64) << 32) | s1 as u64
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    fn total_ticks(render_fps: u32, seconds: u32) -> u32 {
        let mut accumulator = 0.0;
        (0..render_fps * seconds)
            .map(|_| consume_ticks(&mut accumulator, 1.0 / render_fps as f32, 1.0 / 60.0))
            .sum()
    }

    #[test]
    fn game_speed_does_not_depend_on_frame_rate() {
        for render_fps in [20, 30, 45, 60, 144, 240] {
            let ticks = total_ticks(render_fps, 10);
            assert!(
                (598..=600).contains(&ticks),
                "{render_fps} fps ran {ticks} ticks in 10 s"
            );
        }
    }

    #[test]
    fn long_stall_is_capped_and_dropped() {
        let mut accumulator = 0.0;
        assert_eq!(
            consume_ticks(&mut accumulator, 3.0, 1.0 / 60.0),
            MAX_TICKS_PER_UPDATE
        );
        assert_eq!(accumulator, 0.0);
    }

    type Wire = Rc<RefCell<VecDeque<Vec<u8>>>>;

    struct MemoryTransport {
        incoming: Wire,
        outgoing: Wire,
        peer: &'static str,
    }

    impl Transport for MemoryTransport {
        fn send(&mut self, data: &[u8], _to: &str) {
            self.outgoing.borrow_mut().push_back(data.to_vec());
        }

        fn receive(&mut self) -> Vec<(String, Vec<u8>)> {
            self.incoming
                .borrow_mut()
                .drain(..)
                .map(|data| (self.peer.to_string(), data))
                .collect()
        }
    }

    #[derive(Default)]
    struct SumSim {
        state: u64,
    }

    impl Rollbackable for SumSim {
        type Input = u32;

        fn advance(&mut self, inputs: &[u32]) {
            for &input in inputs {
                self.state = self.state.wrapping_mul(31).wrapping_add(input as u64);
            }
        }

        fn save(&self) -> Vec<u8> {
            self.state.to_le_bytes().to_vec()
        }

        fn load(&mut self, data: &[u8]) {
            self.state = u64::from_le_bytes(data.try_into().unwrap());
        }
    }

    fn pair(conditions: NetworkConditions) -> [RollbackSession<u32>; 2] {
        let wires: [Wire; 2] = Default::default();
        [0, 1].map(|player| {
            RollbackSession::new(
                RollbackConfig {
                    mode: SessionMode::OnlineOver {
                        transport: Box::new(MemoryTransport {
                            incoming: wires[player].clone(),
                            outgoing: wires[1 - player].clone(),
                            peer: ["a", "b"][1 - player],
                        }),
                        remote_addr: ["a", "b"][1 - player].to_string(),
                        local_player: player,
                    },
                    conditions: Some(NetworkConditions {
                        seed: conditions.seed + player as u64,
                        ..conditions
                    }),
                    ..Default::default()
                },
                false,
            )
            .unwrap()
        })
    }

    fn time_to_connect(conditions: NetworkConditions) -> Duration {
        let mut sessions = pair(conditions);
        let mut sims = [SumSim::default(), SumSim::default()];
        let start = Instant::now();
        while !sessions.iter().all(|s| s.stats().synchronized) {
            for (session, sim) in sessions.iter_mut().zip(&mut sims) {
                session.tick(&[1, 1], sim);
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never connected");
            std::thread::sleep(Duration::from_millis(5));
        }
        start.elapsed()
    }

    #[test]
    fn connects_quickly_when_handshake_packets_are_lost() {
        let worst = std::thread::scope(|scope| {
            let runs: Vec<_> = (0..16)
                .map(|run| {
                    scope.spawn(move || {
                        time_to_connect(NetworkConditions {
                            latency_ms: 40.0,
                            jitter_ms: 10.0,
                            loss: 0.1,
                            seed: 100 + run * 10,
                        })
                    })
                })
                .collect();
            runs.into_iter().map(|r| r.join().unwrap()).max().unwrap()
        });
        println!("slowest connection: {worst:?}");
        assert!(worst < Duration::from_secs(3), "took {worst:?}");
    }

    #[test]
    fn stays_in_sync_on_a_bad_connection() {
        let mut sessions = pair(NetworkConditions {
            latency_ms: 40.0,
            jitter_ms: 10.0,
            loss: 0.02,
            seed: 7,
        });
        let mut sims = [SumSim::default(), SumSim::default()];
        let mut accepted = [0u32; 2];
        let mut rollbacks = 0;
        let start = Instant::now();
        let mut next = start;
        while sessions.iter().any(|s| s.confirmed_frame() < Some(240)) {
            assert!(start.elapsed() < Duration::from_secs(20), "too slow");
            for player in 0..2 {
                let mut inputs = [0; 2];
                inputs[player] = accepted[player] / 3 + 1;
                if sessions[player].tick(&inputs, &mut sims[player]) {
                    accepted[player] += 1;
                    rollbacks += (sessions[player].stats().resimulated > 0) as u32;
                }
            }
            next += Duration::from_secs_f32(1.0 / 60.0);
            std::thread::sleep(next.saturating_duration_since(Instant::now()));
        }
        assert!(sessions.iter().all(|s| !s.desync_detected()));
        assert!(rollbacks > 0, "the bad connection never caused a rollback");
        for session in &sessions {
            println!("{:?}", session.stats());
        }
    }
}
