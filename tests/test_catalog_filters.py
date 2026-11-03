import unittest
from unittest.mock import patch

import server


class CatalogFilterTests(unittest.TestCase):
    def test_validation_and_matching(self):
        filters = server.catalog_filters({'genre': ['drama'], 'yearFrom': ['2020'], 'yearTo': ['2022'], 'minRating': ['7']})
        item = {'genres': ['Drama'], 'year': '2020', 'rating': 7}
        self.assertTrue(server.matches_filters(item, filters))
        for field, value in [('genres', []), ('year', None), ('year', '2019'), ('rating', None), ('rating', 6.9)]:
            self.assertFalse(server.matches_filters({**item, field: value}, filters))
        for args in ({'yearFrom': ['2022'], 'yearTo': ['2020']}, {'minRating': ['nan']}, {'yearFrom': ['12']}):
            with self.assertRaises(ValueError):
                server.catalog_filters(args)

    def test_empty_filtered_page_preserves_more_and_failures(self):
        with patch.object(server, 'shows', return_value=([{'genres': ['Comedy']}], True)):
            result = server.search('', 'tv', 1, 'popular', {'genre': 'Drama'})
        self.assertEqual(result['items'], [])
        self.assertTrue(result['hasMore'])
        self.assertTrue(result['pageComplete'])
        with patch.object(server, 'shows', side_effect=OSError('offline')):
            self.assertFalse(server.search('', 'tv', 1, 'popular', {'genre': 'Drama'})['pageComplete'])


if __name__ == '__main__':
    unittest.main()
