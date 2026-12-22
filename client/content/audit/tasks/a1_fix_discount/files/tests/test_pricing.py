import unittest

from pricing import discounted


class Discounts(unittest.TestCase):
    def test_ten_percent(self):
        self.assertEqual(discounted(1000, 10), 900)

    def test_no_discount(self):
        self.assertEqual(discounted(1999, 0), 1999)

    def test_negative_percent_is_rejected(self):
        with self.assertRaises(ValueError):
            discounted(1000, -5)


if __name__ == "__main__":
    unittest.main()
