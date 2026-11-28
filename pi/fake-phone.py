#!/usr/bin/env python3
"""Play the phone's part of the wireless Android Auto Bluetooth handshake.

Android Auto itself cannot be emulated - it needs Google's app on real
hardware with a real radio - but the Bluetooth half of the handshake is a
small protobuf conversation over RFCOMM, and that part is exactly where a
head unit gets it wrong. This connects as the phone would, on the channel the
phone would use, and checks what the head unit says.

    ./pi/fake-phone.py D8:3A:DD:CB:11:EA [channel]

The head unit has to be paired first, since its profile asks for
authentication. Nothing here touches Wi-Fi: it stops once the credentials
have been handed over, which is the point at which a real phone would leave
Bluetooth behind and join the access point.
"""

import socket
import struct
import sys

DEFAULT_CHANNEL = 22

SOCKET_INFO_REQUEST = 1
NETWORK_INFO_REQUEST = 2
NETWORK_INFO_MESSAGE = 3
SOCKET_INFO_RESPONSE = 7

SECURITY_MODES = {
    0: "unknown", 1: "open", 2: "wep64", 3: "wep128", 4: "wpa",
    8: "wpa2", 12: "wpa/wpa2", 20: "wpa-enterprise", 24: "wpa2-enterprise",
    28: "wpa/wpa2-enterprise",
}
AP_TYPES = {0: "static", 1: "dynamic"}


def varint(buf, i):
    """Read a protobuf varint, returning the value and the next offset."""
    value = shift = 0
    while True:
        byte = buf[i]
        i += 1
        value |= (byte & 0x7F) << shift
        if not byte & 0x80:
            return value, i
        shift += 7


def fields(buf):
    """Decode a protobuf message into {field number: value}.

    Only the two wire types these messages use: varints and length delimited
    byte strings. Enough to read the whole Bluetooth conversation.
    """
    out, i = {}, 0
    while i < len(buf):
        key, i = varint(buf, i)
        number, wire = key >> 3, key & 7
        if wire == 0:
            out[number], i = varint(buf, i)
        elif wire == 2:
            length, i = varint(buf, i)
            out[number] = buf[i:i + length]
            i += length
        else:
            raise ValueError(f"unexpected wire type {wire} for field {number}")
    return out


def send(sock, kind, payload=b""):
    sock.sendall(struct.pack(">HH", len(payload), kind) + payload)


def recv(sock):
    header = b""
    while len(header) < 4:
        chunk = sock.recv(4 - len(header))
        if not chunk:
            raise EOFError("the head unit closed the connection")
        header += chunk
    length, kind = struct.unpack(">HH", header)
    body = b""
    while len(body) < length:
        chunk = sock.recv(length - len(body))
        if not chunk:
            raise EOFError("the head unit closed the connection mid-message")
        body += chunk
    return kind, body


def text(value):
    return value.decode("utf-8", "replace") if isinstance(value, bytes) else value


def main():
    if len(sys.argv) not in (2, 3):
        sys.exit(f"usage: {sys.argv[0]} <head unit bluetooth address> [channel]")
    address = sys.argv[1]
    # The channel belongs in the SDP record; this is a convenience for probing.
    channel = int(sys.argv[2]) if len(sys.argv) == 3 else DEFAULT_CHANNEL

    sock = socket.socket(socket.AF_BLUETOOTH, socket.SOCK_STREAM,
                         socket.BTPROTO_RFCOMM)
    sock.settimeout(20)
    print(f"connecting to {address} on rfcomm channel {channel}")
    sock.connect((address, channel))
    print("connected")

    problems = []

    # The head unit speaks first, with where to dial back.
    kind, body = recv(sock)
    if kind != SOCKET_INFO_REQUEST:
        problems.append(f"expected a socket info request (1), got {kind}")
    got = fields(body)
    ip, port = text(got.get(1, b"")), got.get(2)
    print(f"socket info request: ip={ip} port={port}")
    if not ip:
        problems.append("no ip address in the socket info request")

    # Then the phone asks for the network to join.
    send(sock, NETWORK_INFO_REQUEST)
    kind, body = recv(sock)
    if kind != NETWORK_INFO_MESSAGE:
        problems.append(f"expected network info (3), got {kind}")
    got = fields(body)
    ssid, psk = text(got.get(1, b"")), text(got.get(2, b""))
    mac = text(got.get(3, b""))
    security = SECURITY_MODES.get(got.get(4), got.get(4))
    ap_type = AP_TYPES.get(got.get(5), got.get(5))
    print(f"network info: ssid={ssid!r} psk={psk!r} bssid={mac} "
          f"security={security} ap={ap_type}")

    if not ssid:
        problems.append("no ssid")
    if not psk:
        problems.append("no passphrase")
    if not mac or set(mac) <= set("0:"):
        problems.append(f"the bssid is unset or a placeholder: {mac!r}")
    if security != "wpa2":
        problems.append(f"security mode is {security}, and a phone wants wpa2")

    # A real phone would now join the access point. Tell the head unit the
    # socket details were good, which is what it waits for before listening.
    send(sock, SOCKET_INFO_RESPONSE, b"\x18\x00")  # field 3 varint 0 = success
    print("sent socket info response: success")

    sock.close()

    if problems:
        print("\nproblems:")
        for problem in problems:
            print(f"  - {problem}")
        return 1
    print("\nthe bluetooth half of the handshake is correct")
    return 0


if __name__ == "__main__":
    sys.exit(main())
