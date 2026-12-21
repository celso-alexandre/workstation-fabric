//! What the system sound captures, decided over a snapshot of PipeWire's
//! graph as its registry describes it (D54): every application's playback
//! stream, except those of this process, those with a link group (loopbacks,
//! filters, echo cancellers, whose streams carry other streams) and those
//! downstream of a node of this process. Pure, so the rules are unit-tested.

use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Node {
    class: String,
    client: Option<u32>,
    /// Known once the node's own properties arrived: its global lacks it.
    link_group: Option<String>,
    described: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Port {
    node: u32,
    output: bool,
    channel: String,
    monitor: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Link {
    from: u32,
    to: u32,
}

/// A link to make: output node and port, input node and port.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Wanted {
    pub output_node: u32,
    pub output_port: u32,
    pub input_node: u32,
    pub input_port: u32,
}

/// The nodes, ports, links and clients of the registry, by global id.
#[derive(Debug, Default)]
pub struct Graph {
    nodes: BTreeMap<u32, Node>,
    ports: BTreeMap<u32, Port>,
    links: BTreeMap<u32, Link>,
    /// Each client's `pipewire.sec.pid`, which the server sets.
    clients: BTreeMap<u32, Option<u32>>,
}

const NODE: &str = "PipeWire:Interface:Node";
const PORT: &str = "PipeWire:Interface:Port";
const LINK: &str = "PipeWire:Interface:Link";
const CLIENT: &str = "PipeWire:Interface:Client";
/// What an application's playback stream is.
const PLAYBACK: &str = "Stream/Output/Audio";

impl Graph {
    /// A global of `kind` with the properties that `property` looks up.
    /// Others are ignored, as are ports and links without their nodes.
    pub fn add<'a>(&mut self, id: u32, kind: &str, property: impl Fn(&str) -> Option<&'a str>) {
        let number = |key| property(key).and_then(|v| v.parse::<u32>().ok());
        match kind {
            NODE => {
                let node = Node {
                    class: property("media.class").unwrap_or_default().to_owned(),
                    client: number("client.id"),
                    ..Node::default()
                };
                self.nodes.insert(id, node);
            }
            PORT => {
                let Some(node) = number("node.id") else {
                    return;
                };
                let port = Port {
                    node,
                    output: property("port.direction") == Some("out"),
                    channel: property("audio.channel").unwrap_or_default().to_owned(),
                    monitor: property("port.monitor") == Some("true"),
                };
                self.ports.insert(id, port);
            }
            LINK => {
                if let (Some(from), Some(to)) =
                    (number("link.output.node"), number("link.input.node"))
                {
                    self.links.insert(id, Link { from, to });
                }
            }
            CLIENT => {
                self.clients.insert(id, number("pipewire.sec.pid"));
            }
            _ => {}
        }
    }

    /// The node's own properties arrived, with its link group if it has
    /// one. Until then it is not captured: it could be a filter's stream.
    pub fn describe(&mut self, id: u32, link_group: Option<&str>) {
        if let Some(node) = self.nodes.get_mut(&id) {
            node.link_group = link_group.map(str::to_owned);
            node.described = true;
        }
    }

    pub fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.ports.remove(&id);
        self.links.remove(&id);
        self.clients.remove(&id);
    }

    /// The nodes of the clients of process `pid`.
    fn ours(&self, pid: u32) -> BTreeSet<u32> {
        let ours = |client: &Option<u32>| {
            client
                .and_then(|client| self.clients.get(&client).copied().flatten())
                .is_some_and(|client_pid| client_pid == pid)
        };
        let nodes = self.nodes.iter().filter(|(_, node)| ours(&node.client));
        nodes.map(|(id, _)| *id).collect()
    }

    /// The nodes that what `from` plays can reach: through links (from a
    /// sink through its monitor too, which are ports of the sink) and from a
    /// node to the others of its link group. Not `from` itself unless a
    /// path leads back to it. Each node is visited once, so cycles end.
    // ponytail: scans every link and node per visited node, and runs on every
    // registry event; index links by node if graphs reach thousands of objects.
    fn downstream(&self, from: &BTreeSet<u32>) -> BTreeSet<u32> {
        let mut reached = BTreeSet::new();
        let mut next: Vec<u32> = from.iter().copied().collect();
        while let Some(node) = next.pop() {
            let linked = self.links.values().filter(|l| l.from == node).map(|l| l.to);
            let group = self.nodes.get(&node).and_then(|n| n.link_group.as_ref());
            let siblings = self.nodes.iter().filter(|(id, n)| {
                **id != node && group.is_some() && n.link_group.as_ref() == group
            });
            for to in linked
                .chain(siblings.map(|(id, _)| *id))
                .collect::<Vec<_>>()
            {
                if reached.insert(to) {
                    next.push(to);
                }
            }
        }
        reached
    }

    /// The playback streams that the system sound of process `pid` takes.
    pub fn captured(&self, pid: u32) -> BTreeSet<u32> {
        let ours = self.ours(pid);
        let downstream = self.downstream(&ours);
        let nodes = self.nodes.iter().filter(|(id, node)| {
            node.class == PLAYBACK
                && node.described
                && !ours.contains(id)
                && node.link_group.is_none()
                && !downstream.contains(id)
        });
        nodes.map(|(id, _)| *id).collect()
    }

    /// The links from the captured streams' output ports to the input ports
    /// of `into`: front left to front left, front right to front right, mono
    /// and front center to both; other channels are left out. PipeWire mixes
    /// what several links bring to one port.
    pub fn wanted(&self, pid: u32, into: u32) -> BTreeSet<Wanted> {
        let inputs: Vec<(u32, &str)> = self
            .ports
            .iter()
            .filter(|(_, p)| p.node == into && !p.output)
            .map(|(id, p)| (*id, p.channel.as_str()))
            .collect();
        let captured = self.captured(pid);
        let mut wanted = BTreeSet::new();
        for (id, port) in &self.ports {
            if !port.output || port.monitor || !captured.contains(&port.node) {
                continue;
            }
            let targets: &[&str] = match port.channel.as_str() {
                "FL" => &["FL"],
                "FR" => &["FR"],
                "MONO" | "FC" => &["FL", "FR"],
                _ => &[],
            };
            for (input, channel) in &inputs {
                if targets.contains(channel) {
                    wanted.insert(Wanted {
                        output_node: port.node,
                        output_port: *id,
                        input_node: into,
                        input_port: *input,
                    });
                }
            }
        }
        wanted
    }

    /// Whether `node` is linked from a node of process `pid`: a microphone
    /// capture that records this process's virtual microphone.
    pub fn records_ours(&self, pid: u32, node: u32) -> bool {
        let ours = self.ours(pid);
        self.links
            .values()
            .any(|link| link.to == node && ours.contains(&link.from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const US: u32 = 100;
    const THEM: u32 = 200;

    /// Builds graphs the way the registry describes them.
    #[derive(Default)]
    struct Build {
        graph: Graph,
        next: u32,
    }

    impl Build {
        fn add(&mut self, kind: &str, props: &[(&str, &str)]) -> u32 {
            self.next += 1;
            let id = self.next;
            let lookup = |key: &str| props.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
            self.graph.add(id, kind, lookup);
            id
        }

        fn client(&mut self, pid: u32) -> u32 {
            self.add(CLIENT, &[("pipewire.sec.pid", &pid.to_string())])
        }

        /// A node of `class` with ports of `channels`, inputs or outputs.
        fn node(
            &mut self,
            client: u32,
            class: &str,
            group: Option<&str>,
            output: bool,
            channels: &[&str],
        ) -> (u32, Vec<u32>) {
            let client = client.to_string();
            let node = self.add(NODE, &[("media.class", class), ("client.id", &client)]);
            self.graph.describe(node, group);
            let ports = channels
                .iter()
                .map(|channel| {
                    let id = node.to_string();
                    let direction = if output { "out" } else { "in" };
                    self.add(
                        PORT,
                        &[
                            ("node.id", &id),
                            ("port.direction", direction),
                            ("audio.channel", channel),
                        ],
                    )
                })
                .collect();
            (node, ports)
        }

        fn link(&mut self, from: u32, to: u32) -> u32 {
            let (from, to) = (from.to_string(), to.to_string());
            self.add(
                LINK,
                &[("link.output.node", &from), ("link.input.node", &to)],
            )
        }
    }

    /// The system capture of this process, with its two inputs.
    fn with_capture(b: &mut Build) -> (u32, u32, [u32; 2]) {
        let us = b.client(US);
        let (capture, ports) = b.node(us, "Stream/Input/Audio", None, false, &["FL", "FR"]);
        (us, capture, [ports[0], ports[1]])
    }

    #[test]
    fn an_application_is_captured_with_its_channels_in_place() {
        let mut b = Build::default();
        let (_, capture, [fl, fr]) = with_capture(&mut b);
        let them = b.client(THEM);
        let (player, out) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        let (mono, mono_out) = b.node(them, PLAYBACK, None, true, &["MONO"]);
        let (surround, ports) = b.node(them, PLAYBACK, None, true, &["FC", "LFE", "RL"]);
        assert_eq!(b.graph.captured(US), [player, mono, surround].into());
        let link = |output_node, output_port, input_port| Wanted {
            output_node,
            output_port,
            input_node: capture,
            input_port,
        };
        let expected = [
            link(player, out[0], fl),
            link(player, out[1], fr),
            link(mono, mono_out[0], fl),
            link(mono, mono_out[0], fr),
            link(surround, ports[0], fl),
            link(surround, ports[0], fr),
        ];
        assert_eq!(b.graph.wanted(US, capture), expected.into());
        // Gone with its node's ports.
        for port in out {
            b.graph.remove(port);
        }
        assert_eq!(b.graph.wanted(US, capture).len(), 4);
    }

    #[test]
    fn the_streams_of_this_process_are_left_out() {
        let mut b = Build::default();
        let (us, capture, _) = with_capture(&mut b);
        // Another connection of this process: its output.
        let second = b.client(US);
        b.node(us, PLAYBACK, None, true, &["FL", "FR"]);
        b.node(second, PLAYBACK, None, true, &["FL", "FR"]);
        assert!(b.graph.captured(US).is_empty());
        assert!(b.graph.wanted(US, capture).is_empty());
        // A client without a pid is not this process.
        let unknown = b.add(CLIENT, &[]);
        let (stranger, _) = b.node(unknown, PLAYBACK, None, true, &["FL"]);
        assert_eq!(b.graph.captured(US), [stranger].into());
    }

    /// Names prove nothing: a stream of another process named like `wsf`'s
    /// own is captured.
    #[test]
    fn another_process_with_the_same_names_is_captured() {
        let mut b = Build::default();
        with_capture(&mut b);
        let them = b.client(THEM);
        let node = b.add(
            NODE,
            &[
                ("media.class", PLAYBACK),
                ("client.id", &them.to_string()),
                ("node.name", "wsf-output"),
            ],
        );
        // Not before its own properties say whether it has a link group.
        assert!(b.graph.captured(US).is_empty());
        b.graph.describe(node, None);
        assert_eq!(b.graph.captured(US), [node].into());
    }

    /// An application that plays into a filter: the filter's stream carries
    /// it, so only the application is captured, once.
    #[test]
    fn streams_of_a_link_group_are_left_out() {
        let mut b = Build::default();
        let (_, _, _) = with_capture(&mut b);
        let them = b.client(THEM);
        let filter = b.client(THEM + 1);
        let (sink, _) = b.node(filter, "Audio/Sink", Some("filter-1"), false, &["FL", "FR"]);
        let (carried, _) = b.node(filter, PLAYBACK, Some("filter-1"), true, &["FL", "FR"]);
        let (player, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        b.link(player, sink);
        let (speakers, _) = b.node(filter, "Audio/Sink", None, false, &["FL", "FR"]);
        b.link(carried, speakers);
        assert_eq!(b.graph.captured(US), [player].into());
    }

    /// What `wsf` plays goes on through a chain without link groups; every
    /// playback stream on it is left out, the others are not.
    #[test]
    fn a_chain_downstream_of_this_process_is_left_out() {
        let mut b = Build::default();
        let (us, _, _) = with_capture(&mut b);
        let them = b.client(THEM);
        let (output, _) = b.node(us, PLAYBACK, None, true, &["FL", "FR"]);
        let (sink, _) = b.node(them, "Audio/Sink", None, false, &["FL", "FR"]);
        // A recorder of the sink's monitor that plays on: one node here.
        let (relay, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        let (last, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        let (player, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        b.link(output, sink);
        b.link(sink, relay);
        b.link(relay, last);
        b.link(player, sink);
        assert_eq!(b.graph.captured(US), [player].into());
    }

    /// An application that records the virtual microphone and plays it back
    /// through a sink of its own link group, then to a second application
    /// that records that sink's monitor and plays on.
    #[test]
    fn what_plays_back_the_virtual_microphone_is_left_out() {
        let mut b = Build::default();
        let (us, _, _) = with_capture(&mut b);
        let them = b.client(THEM);
        let (microphone, _) = b.node(us, "Audio/Source", None, true, &["MONO"]);
        let (recorder, _) = b.node(them, "Stream/Input/Audio", Some("app"), false, &["MONO"]);
        let (sink, _) = b.node(them, "Audio/Sink", Some("app"), false, &["FL", "FR"]);
        let (onward, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        b.link(microphone, recorder);
        b.link(sink, onward);
        assert!(b.graph.captured(US).is_empty());
        // Without the virtual microphone it would be captured.
        b.graph.remove(microphone);
        assert_eq!(b.graph.captured(US), [onward].into());
    }

    #[test]
    fn a_cycle_ends() {
        let mut b = Build::default();
        let (us, _, _) = with_capture(&mut b);
        let them = b.client(THEM);
        let (output, _) = b.node(us, PLAYBACK, None, true, &["FL", "FR"]);
        let (a, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        let (c, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        let (d, _) = b.node(them, PLAYBACK, None, true, &["FL", "FR"]);
        b.link(output, a);
        b.link(a, c);
        b.link(c, a);
        b.link(c, output);
        b.link(d, d);
        assert_eq!(b.graph.captured(US), [d].into());
    }

    #[test]
    fn a_microphone_capture_linked_from_this_process_is_found() {
        let mut b = Build::default();
        let us = b.client(US);
        let them = b.client(THEM);
        let (virtual_microphone, _) = b.node(us, "Audio/Source", None, true, &["MONO"]);
        let (source, _) = b.node(them, "Audio/Source", None, true, &["MONO"]);
        let (capture, _) = b.node(us, "Stream/Input/Audio", None, false, &["MONO"]);
        let real = b.link(source, capture);
        assert!(!b.graph.records_ours(US, capture));
        b.graph.remove(real);
        b.link(virtual_microphone, capture);
        assert!(b.graph.records_ours(US, capture));
        assert!(!b.graph.records_ours(THEM, capture));
    }
}
