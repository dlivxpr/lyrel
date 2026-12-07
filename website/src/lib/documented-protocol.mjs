import pushSource from '../../../crates/lyrel-wire/src/push.rs?raw';
import holderSource from '../../../crates/lyrel-wire/src/holder.rs?raw';
import { readProtocolVersion } from './read-protocol-version.mjs';

export const pushVersion = readProtocolVersion(pushSource, 'VERSION');
export const holderVersion = readProtocolVersion(holderSource, 'VERSION_V2');
export const remoteRuntimeName = 'lyrel-runtime';
