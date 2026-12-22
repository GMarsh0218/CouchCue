export const genres = {
  movie: ['Action', 'Adventure', 'Animation', 'Comedy', 'Crime', 'Documentary', 'Drama', 'Family', 'Fantasy', 'History', 'Horror', 'Music', 'Mystery', 'Romance', 'Science Fiction', 'TV Movie', 'Thriller', 'War', 'Western'],
  tv: ['Action', 'Adventure', 'Anime', 'Children', 'Comedy', 'Crime', 'DIY', 'Drama', 'Espionage', 'Family', 'Fantasy', 'Food', 'History', 'Horror', 'Legal', 'Medical', 'Music', 'Mystery', 'Nature', 'Romance', 'Science-Fiction', 'Sports', 'Supernatural', 'Thriller', 'Travel', 'War', 'Western'],
};
export const years = Array.from({ length: 131 }, (_, i) => 2100 - i);
export const ratings = [5, 6, 7, 8, 9];
export const noFilters = { genre: '', yearFrom: '', yearTo: '', minRating: '' };

// Links can be edited or outdated, so drop values the controls can't show.
export function parseCatalog(search) {
  const params = new URLSearchParams(search);
  const pick = (name, allowed) => {
    const value = params.get(name) || '';
    return allowed.some(option => String(option) === value) ? value : '';
  };
  const kind = pick('kind', ['movie', 'tv']) || 'movie';
  const yearFrom = pick('yearFrom', years);
  const yearTo = pick('yearTo', years);
  return {
    searchQuery: (params.get('q') || '').trim().slice(0, 200),
    kind,
    sort: pick('sort', ['popular', 'rating', 'newest']) || 'popular',
    filters: {
      genre: pick('genre', genres[kind]),
      yearFrom,
      yearTo: yearFrom && yearTo && Number(yearTo) < Number(yearFrom) ? '' : yearTo,
      minRating: pick('minRating', ratings),
    },
  };
}

// Leaves out defaults so the plain catalog stays at "/".
export function catalogParams({ searchQuery, kind, sort, filters }) {
  const values = { q: searchQuery, kind: kind === 'movie' ? '' : kind, sort: sort === 'popular' ? '' : sort, ...filters };
  return new URLSearchParams(Object.entries(values).filter(([, value]) => value)).toString();
}

const titlePattern = /^(movie|tv)-(tmdb|yts|tvmaze)-(\d{1,12})$/;

export function titleRef(item) {
  const ref = `${item.kind}-${item.source || (item.kind === 'tv' ? 'tvmaze' : 'yts')}-${item.id}`;
  return titlePattern.test(ref) ? ref : '';
}

export function parseTitleRef(ref) {
  const [, kind, source, id] = titlePattern.exec(ref || '') || [];
  return id ? { kind, source, id } : null;
}
