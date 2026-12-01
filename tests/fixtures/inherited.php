<?php
// Members reached through the bases (decision 0070): synthetic.
namespace Shop;

use Shop\Base\Model;
use Shop\Traits\Counts;

interface Priced extends Base\Pricing
{
    public function price();
}

trait Totals
{
    use Counts;

    public function total()
    {
        return $this->tally() + $this->missing();
    }
}

trait Plain
{
    public function run()
    {
        return $this->missing();
    }
}

class Cart extends Model implements Priced
{
    use Totals, Plain;
    use \Shop\Traits\Logs;

    public function price()
    {
        return $this->total() + self::fee() + static::make() + $this->items + parent::make();
    }
}

class Lone
{
    public function go()
    {
        $x = new class extends Model {
            public function run()
            {
                return $this->total();
            }
        };
        return $this->missing();
    }
}

enum Kind
{
    use Plain;

    public function label()
    {
        return $this->run();
    }
}

trait Named
{
    public function name()
    {
        return 'n';
    }
}

class Labelled extends Model
{
    use Named {
        name as label;
        name as protected;
        Named::name as title;
    }

    public function go()
    {
        return $this->label() + $this->title() + $this->name() + $this->other();
    }
}
