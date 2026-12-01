import controlSource from '../../../crates/lyrel-protocol/src/daemon/control.rs?raw';
import paneSource from '../../../crates/lyrel-protocol/src/daemon/protocol.rs?raw';
import { readProtocolVersion } from './read-protocol-version.mjs';

export const controlVersion = readProtocolVersion(controlSource, 'CONTROL_VERSION');
export const paneVersion = readProtocolVersion(paneSource, 'PROTOCOL_VERSION');
export const remoteServerName = `lyrel-server-c${controlVersion}p${paneVersion}`;
