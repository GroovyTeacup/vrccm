export function gallery(fixture = 'gallery-v1') {
  const media = {};
  const author = { authorId: 'usr_00000000-0000-4000-8000-000000000001', authorName: 'Fixture' };
  const worlds = Array.from({ length: 128 }, (_, index) => {
    const n = String(index + 1);
    const name = `W${n.padStart(3, '0')}`;
    const thumbnailPath = `tiles/${name}.png`;
    media[thumbnailPath] = { width: 160, height: 100, color: `hsl(${index * 47 % 360} 40% 32%)` };
    return {
      id: `wrld_00000000-0000-4000-8000-${n.padStart(12, '0')}`, name, ...author, description: '',
      capacity: 16, recommendedCapacity: 8, releaseStatus: 'public', imageUrl: '', thumbnailImageUrl: '',
      thumbnailPath, createdAt: null, updatedAt: null, publicationDate: null, labsPublicationDate: null,
      visits: 0, apiFavoriteCount: 0, previewYoutubeId: null, platforms: ['standalonewindows'],
      addedAt: new Date(Date.UTC(2026, 11, 1, 12, -index)).toISOString(), lastRefreshedAt: null,
      favorited: false, fetchError: null, lastVisitedAt: null, note: '', visitCount: 0, userTags: [], apiTags: [],
    };
  });
  const pictures = [
    ['P099', 99, 800, 600, '#7947c7'],
    ['P042', 42, 960, 540, '#008781'],
    ['P043', 42, 540, 960, '#f2a325'],
  ].map(([name, n, width, height, color], index) => {
    const world = worlds[n - 1];
    const path = `photos/${name}.png`;
    const thumb = `tiles/${name}.png`;
    const scale = 160 / Math.max(width, height);
    media[path] = { width, height, color };
    media[thumb] = { width: width * scale, height: height * scale, color };
    return { path, thumb, fileName: `${name}.png`, width, height, worldId: world.id, worldName: world.name,
      takenAt: `2026-11-${28 - index}T12:00:00Z`, ...author, favorited: false, fileSize: 8192,
      instanceId: '10001', note: '', players: [] };
  });
  if (fixture === 'tags-v1') {
    worlds[0].userTags = ['Film'];
    worlds[1].userTags = ['Film', 'Quiet'];
    worlds[2].userTags = ['Quiet'];
    return { worlds, pictures, media, tagged: true };
  }
  if (fixture !== 'gallery-v1') throw new Error('Unknown fixture');
  return { worlds, pictures, media };
}

export function caseSeed(fixture = 'tags-v1') {
  const { worlds, pictures } = gallery(fixture);
  return { version: 1,
    worlds: worlds.map(({ id, name, addedAt, thumbnailPath, userTags }) => ({ id, name, addedAt, thumbnailPath, userTags })),
    pictures: pictures.map(({ path, thumb, worldId, takenAt, width, height, fileSize }) =>
      ({ path, thumb, worldId, takenAt, width, height, fileSize })),
  };
}
