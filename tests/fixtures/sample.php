<?php

declare(strict_types=1);

namespace App\Billing;

use App\Support\Money;

/**
 * Formats an amount for display.
 *
 * @param int $cents
 */
function format_amount(int $cents): string
{
    $round = function (int $n) use ($cents): int {
        return $n;
    };
    return (string) $round($cents);
}

if (!function_exists('legacy_total')) {
    function legacy_total(array $items): int
    {
        return array_sum($items);
    }
}

interface Payable
{
    /** The amount due, in cents. */
    public function amountDue(): int;
}

trait Logs
{
    protected function log(string $line): void
    {
        echo $line;
    }
}

/* A plain comment is not a doc. */
#[Entity]
abstract class Invoice implements Payable
{
    use Logs;

    public const PREFIX = 'INV';
    private int $total = 0;

    public function __construct(private string $number)
    {
    }

    /**
     * Adds one line to the invoice.
     */
    public function addLine(int $cents): void
    {
        $this->total += $cents;
    }

    protected function check(): bool
    {
        return $this->total >= 0;
    }

    private function reset(): void
    {
        $this->total = 0;
    }

    public static function draft(): static
    {
        return new static('draft');
    }

    function legacy()
    {
        return new class {
            public function hidden(): void {}
        };
    }

    abstract public function amountDue(): int;
}
?>
<p>Total: <?= format_amount(100) ?></p>
<?php

enum Status: string
{
    case Paid = 'paid';
    case Open = 'open';

    public function label(): string
    {
        return ucfirst($this->value);
    }
}

function broken($a {
    return $a;
}

final class Receipt
{
    public function print(): string
    {
        return 'receipt';
    }
}
?>
</body>
</html>
