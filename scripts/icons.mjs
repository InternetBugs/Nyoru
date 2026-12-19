// Export the original transparent icon without cropping the ears or the tile.
import sharp from 'sharp'
import { mkdir, writeFile } from 'node:fs/promises'
import { fileURLToPath } from 'node:url'

const root = new URL('../', import.meta.url)
const asset = path => fileURLToPath(new URL(path, root))
const icon = asset('docs/brand/nyoru-icon.png')
await mkdir(asset('apps/web/public'), { recursive: true })
const sizes = [16,20,24,32,40,48,64,96,128,256]
const pngs = await Promise.all(sizes.map(size => sharp(icon).resize(size,size,{fit:'contain',background:'#00000000'}).ensureAlpha().png().toBuffer()))
const header = Buffer.alloc(6 + sizes.length * 16)
header.writeUInt16LE(1,2)
header.writeUInt16LE(sizes.length,4)
let offset = header.length
for (const [i, size] of sizes.entries()) {
  const pos = 6 + i * 16
  header[pos] = header[pos + 1] = size % 256
  header.writeUInt16LE(1,pos + 4)
  header.writeUInt16LE(32,pos + 6)
  header.writeUInt32LE(pngs[i].length,pos + 8)
  header.writeUInt32LE(offset,pos + 12)
  offset += pngs[i].length
}
await writeFile(asset('apps/desktop/icons/nyoru.ico'), Buffer.concat([header,...pngs]))
await writeFile(asset('apps/web/public/icon.png'), pngs.at(-1))
await writeFile(asset('apps/web/public/favicon.png'), pngs[3])
await sharp(asset('docs/brand/nyoru.png')).resize(720).webp({quality:90}).toFile(asset('apps/web/public/night.webp'))
