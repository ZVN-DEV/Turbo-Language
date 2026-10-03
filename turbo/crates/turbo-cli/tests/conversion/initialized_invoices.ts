type Invoice = {
  customer: string;
  amount: number;
  paid: boolean;
};

type Summary = {
  count: number;
  total: number;
  firstDouble: number;
  status: string;
};

function summarize(invoices: Invoice[], minimum: number): Summary {
  const amounts: number[] = [];
  let total = 0;
  for (const invoice of invoices) {
    if (invoice.paid && invoice.amount >= minimum) {
      amounts.push(invoice.amount);
      total += invoice.amount;
    }
  }
  const doubled = amounts.map((amount) => amount * 2);
  const count = amounts.length;
  const firstDouble = count === 0 ? 0 : doubled[0];
  let status: string = "";
  if (count === 0) {
    status = "empty";
  } else if (total >= 30) {
    status = "target";
  } else {
    status = "below";
  }
  return { count, total, firstDouble, status };
}

function report(name: string, invoices: Invoice[], minimum: number): void {
  const summary = summarize(invoices, minimum);
  console.log(`${name}|${summary.count}|${summary.total}|${summary.firstDouble}|${summary.status}`);
}

report("base", [
  { customer: "Ada", amount: 12.5, paid: true },
  { customer: "Bea", amount: 7, paid: false },
  { customer: "Cy", amount: 20, paid: true },
  { customer: "Di", amount: 5, paid: true },
  { customer: "Eli", amount: 40, paid: false },
], 10);
report("empty", [], 10);
report("boundary", [
  { customer: "Ada", amount: 10, paid: true },
  { customer: "Bea", amount: 9.5, paid: true },
  { customer: "Cy", amount: 100, paid: false },
], 10);
report("below", [
  { customer: "Ada", amount: 3.5, paid: true },
  { customer: "Bea", amount: 4.25, paid: true },
  { customer: "Cy", amount: 8, paid: false },
], 3);
