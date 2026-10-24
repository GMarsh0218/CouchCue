// Compatibility probe only. The application itself does not load this old dependency.
const { createRequire } = require('node:module');
const probeRequire = createRequire(require('node:path').resolve(__dirname, '../tools/yify-check/package.json'));
const { YifyService } = probeRequire('yify-api');
async function main() {
  console.log('yify-api exports:', Object.keys(probeRequire('yify-api')));
  const service = new YifyService();
  const timeout = setTimeout(() => { console.error('Library request timed out after 15 seconds'); process.exit(1); }, 15000);
  try {
    const result = await service.getMovies({ limit: 1, query_term: 'Interstellar' });
    console.log(JSON.stringify(result, (key, value) => key === 'torrents' ? '[omitted]' : value, 2));
  } finally { clearTimeout(timeout); }
}
main().catch(error => { console.error(error.message); process.exitCode = 1; });
