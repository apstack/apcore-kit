import { readFileSync } from 'node:fs';

const [, , path, option] = process.argv;
const { peerDependencies, devDependencies } = JSON.parse(readFileSync(path === '-' ? 0 : path, 'utf8'));

for (const [name, range] of Object.entries(peerDependencies)) {
  if (name !== 'apcore-js' && name !== 'keytar') console.log(`${name}@${range}`);
}

if (option === '--types') {
  for (const name of ['@types/node', '@types/express', '@types/jsonwebtoken', '@types/js-yaml']) {
    const range = devDependencies?.[name];
    if (range) console.log(`${name}@${range}`);
  }
}
