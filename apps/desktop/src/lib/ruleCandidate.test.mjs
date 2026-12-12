import {test} from 'node:test';
import assert from 'node:assert/strict';
import {endpointHost, ruleCandidate} from './ruleCandidate.ts';

test('domains and IPv4 addresses lose the destination port and match exactly one host', () => {
  assert.deepEqual(ruleCandidate('example.com:443'), {kind: 'DOMAIN', value: 'example.com'});
  assert.deepEqual(ruleCandidate('example.com'), {kind: 'DOMAIN', value: 'example.com'});
  assert.deepEqual(ruleCandidate('192.0.2.1:443'), {kind: 'IP_CIDR', value: '192.0.2.1/32'});
  assert.deepEqual(ruleCandidate(' 192.0.2.1:8443 '), {kind: 'IP_CIDR', value: '192.0.2.1/32'});
});

test('a bare IPv6 endpoint keeps the whole address instead of losing its last group', () => {
  // Before #753 this produced the invalid rule 2001:db8:/128.
  assert.deepEqual(ruleCandidate('2001:db8::1:443'), {kind: 'IP_CIDR', value: '2001:db8::1/128'});
  assert.deepEqual(ruleCandidate('[2001:db8::1]:443'), {kind: 'IP_CIDR', value: '2001:db8::1/128'});
  assert.deepEqual(ruleCandidate('[2001:db8::1]'), {kind: 'IP_CIDR', value: '2001:db8::1/128'});
  assert.deepEqual(ruleCandidate('::1:443'), {kind: 'IP_CIDR', value: '::1/128'});
  assert.deepEqual(ruleCandidate('[::]:443'), {kind: 'IP_CIDR', value: '::/128'});
  assert.deepEqual(ruleCandidate('1:2:3:4:5:6:7:8:443'), {kind: 'IP_CIDR', value: '1:2:3:4:5:6:7:8/128'});
  assert.deepEqual(ruleCandidate('::ffff:192.0.2.1:443'), {kind: 'IP_CIDR', value: '::ffff:192.0.2.1/128'});
});

test('an address that itself ends in a numeric group survives having its port removed', () => {
  // The backend always appends the port, so the final numeric group is the port.
  assert.equal(endpointHost('2001:db8::443:443'), '2001:db8::443');
  assert.equal(endpointHost('2001:db8::443'), '2001:db8::');
});

test('every generated IP rule is a host prefix with a full-length mask', () => {
  for (const raw of ['2001:db8::1:443', '[2001:db8::1]:443', '192.0.2.1:443', '::1:443']) {
    const rule = ruleCandidate(raw);
    assert.equal(rule.kind, 'IP_CIDR');
    const [address, mask] = rule.value.split('/');
    if (address.includes(':'))
      assert.doesNotThrow(() => new URL(`http://[${address}]/`), `${address} must stay a valid IPv6 literal`);
    assert.equal(mask, address.includes(':') ? '128' : '32');
  }
});
