// SPDX-License-Identifier: AGPL-3.0-or-later
//! End-to-end loopback test of the M1 stack: HELLO handshake, signed ticket
//! authentication, and multiplexed frames between two in-memory sessions.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use sglink_authz::{Scope, TicketSigner, TicketVerifier};
use sglink_identity::DeviceKey;
use sglink_session::{
    HelloPayload, Session, SessionFrame, SessionState, StreamKind, Transport, TransportError,
};

#[derive(Clone, Default)]
struct Wire {
    queue: Arc<Mutex<VecDeque<Vec<u8>>>>,
}

impl Wire {
    fn push(&self, bytes: Vec<u8>) {
        self.queue.lock().unwrap().push_back(bytes);
    }
    fn pop(&self) -> Option<Vec<u8>> {
        self.queue.lock().unwrap().pop_front()
    }
}

/// Transport that writes into `out` and reads from `incoming`.
struct LoopTransport {
    outgoing: Wire,
    incoming: Wire,
}

impl Transport for LoopTransport {
    fn send(&mut self, frame: &[u8]) -> Result<(), TransportError> {
        self.outgoing.push(frame.to_vec());
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        Ok(self.incoming.pop())
    }
}

fn pair() -> (Session<LoopTransport>, Session<LoopTransport>) {
    let controller_to_host = Wire::default();
    let host_to_controller = Wire::default();
    let controller = Session::new(LoopTransport {
        outgoing: controller_to_host.clone(),
        incoming: host_to_controller.clone(),
    });
    let host = Session::new(LoopTransport {
        outgoing: host_to_controller,
        incoming: controller_to_host,
    });
    (controller, host)
}

#[test]
fn ticket_authenticated_session_exchanges_frames() {
    let host_key = DeviceKey::from_seed([31u8; 32]);
    let controller_key = DeviceKey::from_seed([32u8; 32]);
    let host_id = host_key.device_id();
    let controller_id = controller_key.device_id();

    let (mut controller, mut host) = pair();

    // --- HELLO both ways ---
    controller
        .send_hello(&HelloPayload::local(
            controller_key.public_key_bytes(),
            vec!["controller".into()],
            "phone",
        ))
        .unwrap();
    host.send_hello(&HelloPayload::local(
        host_key.public_key_bytes(),
        vec!["host".into()],
        "pc",
    ))
    .unwrap();

    let hello_received_by_host =
        HelloPayload::from_envelope(&host.recv_envelope().unwrap().unwrap()).unwrap();
    assert!(hello_received_by_host.supports("controller"));
    let hello_received_by_controller =
        HelloPayload::from_envelope(&controller.recv_envelope().unwrap().unwrap()).unwrap();
    assert!(hello_received_by_controller.supports("host"));

    host.accept_hello(&hello_received_by_host).unwrap();
    controller
        .accept_hello(&hello_received_by_controller)
        .unwrap();
    assert_eq!(host.state(), SessionState::Handshaking);
    assert_eq!(controller.state(), SessionState::Handshaking);

    // --- Host issues a view-only ticket, controller presents it ---
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let signer = TicketSigner::new(DeviceKey::from_seed([31u8; 32]));
    let ticket = signer
        .issue(
            controller_id,
            Scope::VIEW_ONLY,
            [1u8; 16],
            [2u8; 16],
            now,
            now + 600,
            "loopback",
        )
        .unwrap();
    controller.send_ticket(&ticket).unwrap();
    controller.finish_auth().unwrap();
    assert_eq!(controller.state(), SessionState::Active);

    let auth_envelope = host.recv_envelope().unwrap().unwrap();
    let auth = sglink_session::AuthMessage::from_envelope(&auth_envelope).unwrap();
    let verifier = TicketVerifier::new(host_key.public_key_bytes());
    let grant = host
        .accept_ticket(&auth.ticket, &verifier, controller_id, now)
        .unwrap();
    assert_eq!(grant.scope, Scope::VIEW_ONLY);
    assert_eq!(host.state(), SessionState::Active);

    // --- Multiplexed frames both directions ---
    host.send(SessionFrame::new(StreamKind::Screen, b"frame-1".to_vec()))
        .unwrap();
    let frame = controller.recv().unwrap().unwrap();
    assert_eq!(frame.stream, StreamKind::Screen);
    assert_eq!(frame.payload, b"frame-1");

    controller
        .send(SessionFrame::new(StreamKind::Input, b"mouse".to_vec()))
        .unwrap();
    let input = host.recv().unwrap().unwrap();
    assert_eq!(input.stream, StreamKind::Input);

    // Host identity matches the ticket issuer.
    assert_eq!(host_id, signer.host());
}

#[test]
fn expired_ticket_is_rejected_over_the_wire() {
    let host_key = DeviceKey::from_seed([41u8; 32]);
    let controller_key = DeviceKey::from_seed([42u8; 32]);
    let (mut controller, mut host) = pair();
    controller
        .send_hello(&HelloPayload::local(
            controller_key.public_key_bytes(),
            vec![],
            "phone",
        ))
        .unwrap();
    host.send_hello(&HelloPayload::local(
        host_key.public_key_bytes(),
        vec![],
        "pc",
    ))
    .unwrap();
    let host_hello =
        HelloPayload::from_envelope(&controller.recv_envelope().unwrap().unwrap()).unwrap();
    let controller_hello =
        HelloPayload::from_envelope(&host.recv_envelope().unwrap().unwrap()).unwrap();
    controller.accept_hello(&host_hello).unwrap();
    host.accept_hello(&controller_hello).unwrap();

    let signer = TicketSigner::new(DeviceKey::from_seed([41u8; 32]));
    let ticket = signer
        .issue(
            controller_key.device_id(),
            Scope::VIEW_ONLY,
            [1u8; 16],
            [2u8; 16],
            100,
            200,
            "old",
        )
        .unwrap();
    controller.send_ticket(&ticket).unwrap();
    controller.finish_auth().unwrap();
    let auth = sglink_session::AuthMessage::from_envelope(&host.recv_envelope().unwrap().unwrap())
        .unwrap();
    let verifier = TicketVerifier::new(host_key.public_key_bytes());
    let err = host
        .accept_ticket(&auth.ticket, &verifier, controller_key.device_id(), 10_000)
        .unwrap_err();
    assert!(matches!(err, sglink_session::SessionError::Protocol));
    assert_eq!(host.state(), SessionState::Handshaking);
}
