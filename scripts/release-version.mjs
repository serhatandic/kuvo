// Release ordering agrees with the keeper: stable follows all betas of its triplet.
export function newerVersion(candidate, previous) {
  const parts = value => {
    const match = /^(\d+)\.(\d+)\.(\d+)(?:-beta\.(\d+))?$/.exec(value);
    if (!match) return null;
    return [BigInt(match[1]), BigInt(match[2]), BigInt(match[3]), match[4] === undefined, BigInt(match[4] ?? "0")];
  };
  const a = parts(candidate), b = parts(previous);
  if (!a || !b) return false;
  for (let i = 0; i < a.length; ++i) if (a[i] !== b[i]) return a[i] > b[i];
  return false;
}
