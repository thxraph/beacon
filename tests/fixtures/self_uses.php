<?php
// Uses through $this, self, static, parent and the class's name (decision 0069): synthetic.
namespace Shop;

use Shop\Base\Model;
use Shop\Pay\Fees;

class Cart extends Model
{
    public function total()
    {
        return $this->count() + self::fee() + static::fee() + $this->items + $this->missing();
    }

    private function count()
    {
        $add = function ($x) {
            return $this->feeOf($x);
        };
        $twice = fn($x) => $this->count();
        return $add(1) + $twice(2);
    }

    public static function fee()
    {
        return Cart::make() + Cart::LIMIT + Fees::rate();
    }

    public static function make()
    {
        return 1;
    }

    protected function feeOf($x)
    {
        $local = new class {
            public function go()
            {
                return $this->total();
            }
        };
        return parent::feeOf($x) + parent::absent() + $this?->size();
    }

    public function size()
    {
        return $this->size();
    }
}

trait Counts
{
    public function tally()
    {
        return $this->step() + $this->count();
    }

    public function step()
    {
        return 1;
    }
}

class Order
{
    use Counts;

    public function total()
    {
        return $this->count() + $this->tally() + parent::total();
    }

    public function count()
    {
        return Cart::make();
    }
}

function helper($cart)
{
    return $cart->total();
}

class Builder
{
    public function total()
    {
        return 1;
    }

    public function build()
    {
        if (!class_exists('Helper')) {
            class Helper
            {
                public function run()
                {
                    return $this->total();
                }
            }
        }
        return 0;
    }
}
