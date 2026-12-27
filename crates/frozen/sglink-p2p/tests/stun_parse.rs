// SPDX-License-Identifier: AGPL-3.0-or-later
//! STUN Binding 消息编解码测试（离线校验，不依赖网络）。

use sglink_p2p::stun::{
    ATTR_MAPPED_ADDRESS, ATTR_XOR_MAPPED_ADDRESS, BINDING_REQUEST, BINDING_SUCCESS, MAGIC_COOKIE,
    StunError, build_binding_request, parse_binding_response, transaction_id,
};

fn xor_mapped_address(ip: [u8; 4], port: u16, cookie: [u8; 4]) -> Vec<u8> {
    let mut value = vec![0u8, 0x01]; // 保留位 + IPv4 族
    value.extend_from_slice(&(port ^ u16::from_be_bytes([cookie[0], cookie[1]])).to_be_bytes());
    let mut octets = ip;
    for index in 0..4 {
        octets[index] ^= cookie[index];
    }
    value.extend_from_slice(&octets);
    value
}

fn build_response(attrs: &[(u16, Vec<u8>)], transaction: &[u8; 12]) -> Vec<u8> {
    let mut body = Vec::new();
    for (kind, value) in attrs {
        body.extend_from_slice(&kind.to_be_bytes());
        body.extend_from_slice(&(value.len() as u16).to_be_bytes());
        body.extend_from_slice(value);
        while body.len() % 4 != 0 {
            body.push(0);
        }
    }
    let mut message = Vec::new();
    message.extend_from_slice(&BINDING_SUCCESS.to_be_bytes());
    message.extend_from_slice(&(body.len() as u16).to_be_bytes());
    message.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
    message.extend_from_slice(transaction);
    message.extend_from_slice(&body);
    message
}

#[test]
fn binding_request_has_expected_header() {
    let transaction = [7u8; 12];
    let request = build_binding_request(&transaction);
    assert_eq!(request.len(), 20);
    assert_eq!(&request[0..2], &BINDING_REQUEST.to_be_bytes());
    assert_eq!(&request[2..4], &[0, 0]);
    assert_eq!(&request[4..8], &MAGIC_COOKIE.to_be_bytes());
    assert_eq!(&request[8..20], &transaction);
}

#[test]
fn parses_xor_mapped_address() {
    let transaction = transaction_id();
    let cookie = MAGIC_COOKIE.to_be_bytes();
    let attr = xor_mapped_address([117, 69, 71, 130], 42000, cookie);
    let response = build_response(&[(ATTR_XOR_MAPPED_ADDRESS, attr)], &transaction);
    let address = parse_binding_response(&response).expect("parse");
    assert_eq!(address.to_string(), "117.69.71.130:42000");
}

#[test]
fn falls_back_to_plain_mapped_address() {
    let transaction = transaction_id();
    let mut value = vec![0u8, 0x01];
    value.extend_from_slice(&19222u16.to_be_bytes());
    value.extend_from_slice(&[192, 168, 1, 10]);
    let response = build_response(&[(ATTR_MAPPED_ADDRESS, value)], &transaction);
    let address = parse_binding_response(&response).expect("parse");
    assert_eq!(address.to_string(), "192.168.1.10:19222");
}

#[test]
fn rejects_non_success_and_short_messages() {
    assert_eq!(
        parse_binding_response(&[0u8; 10]),
        Err(StunError::TooShort(10))
    );
    let mut bad = build_response(&[], &[0u8; 12]);
    bad[1] = 0x11; // 0x0111 = error response
    assert!(matches!(
        parse_binding_response(&bad),
        Err(StunError::NotSuccess(_))
    ));
    // 没有地址属性
    assert_eq!(
        parse_binding_response(&build_response(&[], &[0u8; 12])),
        Err(StunError::NoAddress)
    );
}
