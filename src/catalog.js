export const genres = {
  movie: ['Action', 'Adventure', 'Animation', 'Comedy', 'Crime', 'Documentary', 'Drama', 'Family', 'Fantasy', 'History', 'Horror', 'Music', 'Mystery', 'Romance', 'Science Fiction', 'TV Movie', 'Thriller', 'War', 'Western'],
  tv: ['Action', 'Adventure', 'Anime', 'Children', 'Comedy', 'Crime', 'DIY', 'Drama', 'Espionage', 'Family', 'Fantasy', 'Food', 'History', 'Horror', 'Legal', 'Medical', 'Music', 'Mystery', 'Nature', 'Romance', 'Science-Fiction', 'Sports', 'Supernatural', 'Thriller', 'Travel', 'War', 'Western'],
};
export const years = Array.from({ length: 201 }, (_, i) => 2100 - i);
export const decades = [
  ...[2020, 2010, 2000, 1990, 1980].map(year => ({ label: `${year}s`, yearFrom: String(year), yearTo: String(year + 9) })),
  { label: 'Before 1980', yearFrom: '', yearTo: '1979' },
];

export function yearLabel(yearFrom, yearTo) {
  const decade = decades.find(option => option.yearFrom === yearFrom && option.yearTo === yearTo);
  if (decade) return decade.label;
  if (yearFrom && yearTo) return yearFrom === yearTo ? yearFrom : `${yearFrom}–${yearTo}`;
  return yearFrom ? `From ${yearFrom}` : yearTo && `Up to ${yearTo}`;
}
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
