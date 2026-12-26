import { isIPv6, SocketAddress } from 'node:net';

// The address limits count by: an IPv4 address as it is, an IPv6 address by its /64, which one
// household or server gets whole (counting each of its addresses would give one sender billions).
export function addressGroup(address: string, prefix: 48 | 64 = 64): string {
  if (!address.includes(':')) return address;
  // Normalize IPv4-mapped addresses, including the hexadecimal spelling.
  if (!isIPv6(address)) return '?';
  const ip = new SocketAddress({ address, family: 'ipv6' }).address;
  if (ip.startsWith('::ffff:') && ip.includes('.')) return ip.slice(7);
  const [head = '', tail] = ip.split('::');
  const left = head ? head.split(':') : [];
  const right = tail ? tail.split(':') : [];
  const groups = tail === undefined ? left : [...left, ...Array(Math.max(0, 8 - left.length - right.length)).fill('0'), ...right];
  return groups.slice(0, prefix / 16).join(':') + '::/' + prefix;
}
