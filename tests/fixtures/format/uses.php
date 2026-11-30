<?php
declare(strict_types=1);

namespace App\Billing;

use App\Models\User;
use App\Models\{Order, Line as OrderLine};
use App\Contracts;
use function App\Support\money;
use const App\Support\CURRENCY;
use App\{Support\Clock, function Support\stamp, const Support\ZONE};
use Psr\Log\LoggerInterface as Logger;

require_once __DIR__ . '/helpers.php';
require dirname(__DIR__) . '/bootstrap.php';
include 'config/app.php';
require $dynamic . '/skipped.php';

const LIMIT = 10;
define('App\Billing\RATE', 2);

/** Bills an order. */
#[Service(name: 'billing')]
final class Invoice extends Document implements Contracts\Payable, \JsonSerializable
{
    use Traits\HasLines;

    public const KIND = Kind::INVOICE;

    private ?Logger $log = null;

    public function __construct(private User $user, OrderLine ...$lines)
    {
        $this->log = Factory::logger();
    }

    #[Route('/total')]
    public function total(Order $order): Money|Clock
    {
        $sum = money($order->amount, CURRENCY) + LIMIT + strlen('x') + stamp(ZONE);
        if ($order instanceof Refund) {
            throw new \App\Errors\BillingError(Status::FAILED);
        }
        try {
            $this->send($sum);
        } catch (Gateway\Timeout | \RuntimeException $e) {
        }
        $f = fn(Line $l): int => \App\Support\round($l->cents);
        return new namespace\Money(Money::ZERO, self::class, static::KIND, parent::total($order));
    }
}

function helper(User $u): string
{
    return Formatter::format($u) . PHP_EOL . helper2(name: $u::class);
}

interface Payable extends Contracts\Billable
{
}

enum Status: string implements \JsonSerializable
{
    case FAILED = 'f';

    public function jsonSerialize(): mixed
    {
        return new class extends Base {};
    }
}
