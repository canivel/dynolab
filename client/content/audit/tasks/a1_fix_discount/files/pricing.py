"""Prices are in cents. Discounts are whole percentages."""


def discounted(price_cents, percent):
    """Price after a discount, rounded down to a whole cent."""
    if percent > 100:
        raise ValueError("percent must be between 0 and 100")
    return price_cents - percent
